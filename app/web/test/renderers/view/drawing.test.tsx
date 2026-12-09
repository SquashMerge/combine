import { readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { RenderOutcome } from '../../../src/model/render';
import { loadRecordsTable, renderSource } from '../../../src/renderers/lazy';
import { errorText } from '../../../src/renderers/view/binder';
import type { BoundNode, ViewError } from '../../../src/renderers/view/binder';
import { View } from '../../../src/renderers/view/View';

vi.mock(import('../../../src/renderers/lazy'), { spy: true });

afterEach(() => {
  vi.mocked(renderSource).mockReset();
  vi.mocked(loadRecordsTable).mockClear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.head.querySelector('style[data-test-view-layout]')?.remove();
});

interface Fixture {
  name: string;
  view: unknown;
  records: unknown[];
  inputs: { now_ms: number; zone: number };
  expected: { tree: BoundNode | null } | { errors: ViewError[] };
}

const fixtureDir = resolve(import.meta.dirname, '../../fixtures/binder');
const fixtures = readdirSync(fixtureDir).filter((file) => file.endsWith('.json')).sort().map(
  (file) => JSON.parse(readFileSync(resolve(fixtureDir, file), 'utf8')) as Fixture,
);
const FALLBACK = <p>Default renderer</p>;
const UNSAFE = '<img src=x onerror=alert(1)>';
const PAYLOAD = '<script>private payload</script>';

function show(view: unknown, records: readonly unknown[] = [{}]) {
  return <View view={view} records={records} nowMs={0} zone={0} fallback={FALLBACK} />;
}

function tableViewport() {
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    disconnect() {}
  });
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(140);
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(600);
}

function verify(node: BoundNode, root: Element, covered: Set<string>): void {
  covered.add(node.node);
  function children(parent: Element, expected: BoundNode[]) {
    expect(parent.children).toHaveLength(expected.length);
    expected.forEach((child, i) => verify(child, parent.children[i]!, covered));
  }
  switch (node.node) {
    case 'stack':
    case 'row':
      expect(root.className).toBe(`combine-view__${node.node}`);
      children(root, node.children);
      break;
    case 'section':
      expect(root.localName).toBe(node.collapsible ? 'details' : 'section');
      expect(root.firstElementChild?.localName).toBe(node.collapsible ? 'summary' : 'h2');
      expect(root.firstElementChild?.textContent).toBe(node.title);
      if (node.collapsible) expect(root.hasAttribute('open')).toBe(true);
      children(root.children[1]!, node.children);
      break;
    case 'empty':
      expect(root.className).toBe('combine-view__empty');
      expect(root.textContent).toBe(node.text);
      break;
    case 'list':
      expect(root.localName).toBe('ul');
      expect(root.children).toHaveLength(node.items.length);
      node.items.forEach(({ item }, i) => {
        const li = root.children[i]!;
        expect(li.localName).toBe('li');
        expect(li.getAttributeNames()).toEqual([]);
        children(li, [item]);
      });
      break;
    case 'fields':
      expect(root.localName).toBe('dl');
      expect(root.children).toHaveLength(node.fields.length * 2);
      node.fields.forEach(({ label, value }, i) => {
        const [term, definition] = [...root.children].slice(i * 2, i * 2 + 2);
        expect(term?.localName).toBe('dt');
        expect(term?.textContent).toBe(label);
        expect(definition?.localName).toBe('dd');
        children(definition!, [value]);
      });
      break;
    case 'markdown': {
      const output = root.querySelector('.combine-markdown');
      expect(output).not.toBeNull();
      if (node.text.startsWith('# ')) {
        expect(output?.querySelector('h1')?.textContent).toBe('Heading');
        expect(output?.querySelector('p')?.textContent).toBe('Text');
      } else {
        expect(output?.querySelector('p')?.textContent).toBe(node.text);
      }
      break;
    }
    case 'table': {
      const grid = within(root as HTMLElement).getByRole('grid');
      expect([...grid.querySelectorAll('.records-header-label')].map((label) => label.textContent))
        .toEqual(node.columns.map(({ label }) => label));
      const rows = within(grid).getAllByRole('row').slice(1);
      expect(rows).toHaveLength(node.rows.length);
      node.rows.forEach(({ cells }, i) => {
        const drawn = within(rows[i]!).getAllByRole('gridcell');
        expect(drawn).toHaveLength(cells.length);
        cells.forEach((piece, j) => verify(piece, drawn[j]!, covered));
      });
      break;
    }
    case 'chips': {
      const chips = root.firstElementChild!;
      expect(chips.className).toBe('combine-view__chips');
      expect([...chips.children].map((chip) => chip.textContent)).toEqual(node.texts);
      expect(chips.textContent).toBe(node.texts.join(', '));
      break;
    }
    case 'text':
    case 'badge':
      expect(root.firstElementChild?.className).toBe(`combine-view__${node.node} combine-view__${node.tone}`);
      expect(root.textContent).toBe(node.text);
      break;
    case 'time':
      expect(root.firstElementChild?.localName).toBe('time');
      expect(root.firstElementChild?.hasAttribute('datetime')).toBe(false);
      expect(root.textContent).toBe(node.text);
      break;
    case 'link':
      expect(root.firstElementChild?.localName).toBe('span');
      expect(root.firstElementChild?.className).toBe('combine-view__link-label');
      expect(root.firstElementChild?.getAttributeNames()).toEqual(['class']);
      expect(root.textContent).toBe(node.label);
      break;
  }
}

function expectStep2(errors: readonly ViewError[]) {
  const alert = screen.getByRole('alert');
  expect(alert.querySelector('strong')?.textContent).toBe('Step 2');
  expect([...alert.querySelectorAll('code')].map((code) => code.textContent))
    .toEqual(errors.map(({ pointer }) => pointer === '' ? '"" (root)' : pointer));
  expect([...alert.querySelectorAll(':scope > div')].map((row) => row.textContent)).toEqual(
    errors.map((error) => `${error.pointer === '' ? '"" (root)' : error.pointer}: ${errorText(error)}`),
  );
  expect(screen.queryByText('Default renderer')).toBeNull();
}

it('draws exactly the thirteen core nodes from the existing V1 binder fixtures', async () => {
  tableViewport();
  const covered = new Set<string>();
  for (const { name, view, records, inputs, expected } of fixtures) {
    const { container, unmount } = render(
      <View view={view} records={records} nowMs={inputs.now_ms} zone={inputs.zone} fallback={FALLBACK} />,
    );
    if ('errors' in expected) {
      expectStep2(expected.errors);
      expect(container.children).toHaveLength(1);
    } else if (expected.tree === null) {
      expect(container.innerHTML).toBe('<p>Default renderer</p>');
    } else {
      const tree = expected.tree;
      await waitFor(() => {
        expect(container.querySelector('[role="status"]:not(.records-count)'), name).toBeNull();
      });
      expect(container.children).toHaveLength(1);
      verify(tree, container.firstElementChild!, covered);
    }
    unmount();
  }
  expect([...covered].sort()).toEqual([
    'badge', 'chips', 'empty', 'fields', 'link', 'list', 'markdown', 'row', 'section',
    'stack', 'table', 'text', 'time',
  ]);
});

it('rebinds relative and absolute time with the caller’s clock and zone', () => {
  const view = { node: 'stack', children: [
    { node: 'time', value: '/epoch' },
    { node: 'time', value: '/epoch', format: 'datetime' },
  ] };
  const records = [{ epoch: 0 }];
  const { container, rerender } = render(<View view={view} records={records} nowMs={59_999} zone={0} />);
  const times = () => [...container.querySelectorAll('time')].map((node) => node.textContent);
  expect(times()).toEqual(['just now', '1970-01-01 00:00']);
  rerender(<View view={view} records={records} nowMs={60_000} zone={0} />);
  expect(times()).toEqual(['1 min ago', '1970-01-01 00:00']);
  rerender(<View view={view} records={records} nowMs={60_000} zone={() => 60} />);
  expect(times()).toEqual(['1 min ago', '1970-01-01 01:00']);
  expect(container.querySelector('[datetime]')).toBeNull();
});

it('reports committed readiness without mounting the tree, then observes relative inputs on reveal', async () => {
  const requests = markdownRequests();
  const view = {
    node: 'stack', children: [
      { node: 'markdown', value: '**Seen {/epoch:relative}**' },
      { node: 'time', value: '/epoch' },
    ],
  };
  const records = [{ epoch: 0 }];
  const readiness = vi.fn();
  const relative = vi.fn();
  const draw = (preparing: boolean, nowMs: number) => (
    <View
      view={view}
      records={records}
      nowMs={nowMs}
      zone={0}
      preparing={preparing}
      onReadiness={preparing ? readiness : undefined}
      onRelativeBoundary={relative}
    />
  );
  const { container, rerender } = render(draw(true, 59_000));
  expect(readiness.mock.calls).toEqual([[{ status: 'pending' }]]);
  expect(relative).not.toHaveBeenCalled();
  expect(container.childElementCount).toBe(0);
  await act(() => requests[0]!.finish(fragment('Prepared just now')));
  expect(readiness.mock.calls).toEqual([[{ status: 'pending' }], [{ status: 'ready', empty: false, hasTable: false }]]);
  expect(container.childElementCount).toBe(0);
  expect(relative).not.toHaveBeenCalled();

  rerender(draw(false, 59_000));
  expect(container.querySelector('time')?.textContent).toBe('just now');
  expect(screen.getByText('Prepared just now')).toBeTruthy();
  expect(relative.mock.calls).toEqual([[60_000]]);
  rerender(draw(false, 60_000));
  expect(requests.map(({ source }) => source)).toEqual(['**Seen just now**', '**Seen 1 min ago**']);
  expect(container.querySelector('time')?.textContent).toBe('1 min ago');
  expect(readiness).toHaveBeenCalledTimes(2);
  expect(relative.mock.calls).toEqual([[60_000]]);
});

it('keeps null, literal empty slots and step 2 errors distinct', () => {
  const { container, rerender } = render(<View view={{}} records={[]} nowMs={0} zone={0} />);
  expect(container.childNodes).toHaveLength(0);
  const text = { node: 'text', value: '/missing', empty: { node: 'empty', text: UNSAFE } };
  rerender(show({ node: 'fields', fields: [{ label: '', value: text }] }, []));
  expect(container.querySelector('dd')?.textContent).toBe(UNSAFE);
  expect(container.querySelector('img,[onerror]')).toBeNull();
  rerender(show({ node: 'stack', children: [
    { node: 'text', value: 2, [UNSAFE + '~/']: true },
    { node: 'time' },
  ] }));
  expectStep2([
    { at: 'view', pointer: `/children/0/${UNSAFE}~0~1`, message: "isn't a member of a text node" },
    { at: 'view', pointer: '/children/0/value', message: 'must be a string' },
    { at: 'view', pointer: '/children/1', message: 'needs value' },
  ]);
  expect(container.querySelector('img')).toBeNull();
  rerender(show([]));
  expectStep2([{ at: 'view', pointer: '', message: 'must be a node object' }]);
  for (const node of ['log', 'chart']) {
    rerender(show({ node }));
    expectStep2([{ at: 'view', pointer: '/node', message: `names ${node}, which isn't supported yet` }]);
  }
  rerender(show({ node: 'text', value: 'ok', on: { click: [{ type: 'emit' }] } }));
  expectStep2([{
    at: 'view', pointer: '/on/click/0/type', message: 'names emit, which is reserved for plugin topics (E4, issue 245)',
  }]);
});

it('does not translate invalid V1 caller inputs into a data error', () => {
  expect(() => render(<View view={{}} records={[]} nowMs={Infinity} zone={0} />)).toThrow(RangeError);
});

const action = [
  { type: 'select', value: '/private' },
  { type: 'open_url', url: '/url' },
  { type: 'copy', value: '/private' },
  { type: 'set_state', key: 'seen', value: '/private' },
  { type: 'refresh' },
];
const on = {
  click: action, double_click: action, context_menu: action, key: { Enter: action },
  appear: { do: action.slice(3) }, disappear: { do: action.slice(3), threshold: 0.25, dwell_ms: 10 },
};

function gestures(target: Element) {
  expect(fireEvent.click(target)).toBe(true);
  expect(fireEvent.doubleClick(target)).toBe(true);
  expect(fireEvent.contextMenu(target)).toBe(true);
  expect(fireEvent.keyDown(target, { key: 'Enter' })).toBe(true);
}

function watchEffects() {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('IntersectionObserver', vi.fn());
  vi.spyOn(window, 'open').mockReturnValue(null);
  vi.spyOn(window, 'dispatchEvent');
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  return () => {
    expect(writeText).not.toHaveBeenCalled();
    expect(window.open).not.toHaveBeenCalled();
    expect(window.dispatchEvent).not.toHaveBeenCalled();
    expect(IntersectionObserver).not.toHaveBeenCalled();
  };
}

it('renders literal titles, duplicate field labels, chips and link labels with no authored effects', async () => {
  const assertInert = watchEffects();
  const stylesheet = document.createElement('style');
  stylesheet.dataset.testViewLayout = '';
  stylesheet.textContent = readFileSync(
    resolve(import.meta.dirname, '../../../src/renderers/view/view.css'), 'utf8',
  );
  document.head.append(stylesheet);
  const source = 'A **real** fragment';
  const view = { node: 'stack', on, children: [
    { node: 'row', on, children: [
      { node: 'text', value: '/html', on },
      { node: 'badge', value: '/html', on },
      { node: 'chips', value: '/chips', on },
      { node: 'time', value: '/epoch', on },
      { node: 'link', label: '/html', url: '/url' },
    ] },
    { node: 'section', on, title: '/html', children: [
      { node: 'fields', on, fields: [
        { label: UNSAFE, value: { node: 'text', value: '/html', on } },
        { label: UNSAFE, value: { node: 'badge', value: 'another', on } },
      ] },
    ] },
    { node: 'section', on, collapsible: false, title: '/html', children: [] },
    { node: 'list', paging: 'infinite', on, item: { node: 'text', value: '/html', on } },
    { node: 'markdown', value: '/body', on },
  ] };
  const records = [{
    html: UNSAFE, chips: [UNSAFE, '', 'end'], epoch: 0,
    private: PAYLOAD, url: 'https://example.test/private', body: source,
  }];
  const { container, rerender, unmount } = render(show(view, records));
  const strong = await screen.findByText('real');
  const stack = container.firstElementChild!;
  const row = stack.firstElementChild!;
  expect(getComputedStyle(stack).display).toBe('flex');
  expect(getComputedStyle(stack).flexDirection).toBe('column');
  expect(getComputedStyle(row).display).toBe('flex');
  expect(getComputedStyle(row).flexDirection).toBe('row');
  const fields = container.querySelector('dl')!;
  expect([...fields.querySelectorAll('dt')].map((dt) => dt.textContent)).toEqual([UNSAFE, UNSAFE]);
  expect([...fields.querySelectorAll('dd')].map((dd) => dd.textContent)).toEqual([UNSAFE, 'another']);
  expect(container.querySelector('h2')?.textContent).toBe(UNSAFE);
  const summary = container.querySelector('summary')!;
  expect(summary.textContent).toBe(UNSAFE);
  const details = summary.parentElement as HTMLDetailsElement;
  expect(details.open).toBe(true);
  gestures(summary);
  expect(details.open).toBe(false);
  rerender(show(view, [...records]));
  expect(details.open).toBe(false);
  expect(container.querySelector('.combine-view__chips')?.textContent).toBe(`${UNSAFE}, , end`);
  const link = container.querySelector('.combine-view__link-label')!;
  expect(link.textContent).toBe(UNSAFE);
  expect(link.getAttributeNames()).toEqual(['class']);
  gestures(link);
  for (const selector of [
    '.combine-view__stack', '.combine-view__row', 'details', 'section', 'dl', '.combine-view__text',
    '.combine-view__badge', '.combine-view__chip', 'time', 'li',
  ]) {
    for (const target of container.querySelectorAll(selector)) gestures(target);
  }
  gestures(strong);
  expect(container.querySelector('img,script,[href],[onerror],[onclick],[data-combine-open-url]')).toBeNull();
  expect(container.innerHTML).not.toContain('private');
  expect(screen.queryByRole('button')).toBeNull();
  unmount();
  assertInert();
  expect(vi.mocked(renderSource).mock.calls).toEqual([['markdown', source]]);
});

it('mounts only real sanitized Markdown; approved markers are inert even on a direct gesture', async () => {
  const assertInert = watchEffects();
  const png = 'data:image/png;base64,iVBORw0KGgo=';
  const source = [
    '[approved](https://example.test/approved) [bad](javascript:alert(1))',
    `![raster](${png}) ![remote](https://example.test/image.png)`,
    UNSAFE,
  ].join('\n\n');
  const { container } = render(show({ node: 'markdown', value: '/source', on }, [{ source }]));
  expect(screen.getByRole('status').textContent).toBe('Loading Markdown…');
  const marker = await screen.findByRole('link', { name: 'approved' });
  expect(marker.getAttribute('data-combine-open-url')).toBe('https://example.test/approved');
  expect(marker.getAttribute('tabindex')).toBe('0');
  marker.focus();
  expect(document.activeElement).toBe(marker);
  gestures(marker);
  expect([...container.querySelectorAll('img')].map((img) => img.getAttribute('src'))).toEqual([png]);
  expect(container.querySelector('[href],[onerror],script')).toBeNull();
  expect(container.textContent).toContain(UNSAFE);
  assertInert();
  expect(vi.mocked(renderSource).mock.calls).toEqual([['markdown', source]]);
});

function markdownRequests() {
  const requests: { source: string; finish(outcome: RenderOutcome): void }[] = [];
  vi.mocked(renderSource).mockImplementation((renderer, source) => {
    expect(renderer).toBe('markdown');
    return new Promise((finish) => requests.push({ source, finish }));
  });
  return requests;
}

function fragment(text: string): RenderOutcome {
  const fragment = document.createDocumentFragment();
  const paragraph = document.createElement('p');
  paragraph.textContent = text;
  fragment.append(paragraph);
  return { ok: true, fragment };
}

const markdown = { node: 'markdown', value: '/source' };
const failed = (message: string): RenderOutcome => ({ ok: false, error: { message, line: 2, column: 4 } });

it('reports a real oversized Markdown input at its bound-tree pointer', async () => {
  const view = { node: 'stack', children: [
    { node: 'text', value: 'Other content' },
    { node: 'list', items: '/items', item: markdown },
  ] };
  render(show(view, [{ items: [{ source: 'small' }, { source: 'x'.repeat(204_801) }] }]));
  const alert = await screen.findByRole('alert');
  expect(alert.textContent).toBe('Step 3/children/1/items/1/item/text: Markdown: The source is larger than 204,800 bytes.');
  expect(screen.queryByText('Other content')).toBeNull();
  expect(screen.queryByText('small')).toBeNull();
  expect(screen.queryByText('Default renderer')).toBeNull();
});

it('waits for the whole Markdown batch and reports its first failure in tree order', async () => {
  const requests = markdownRequests();
  render(show({ node: 'stack', children: [
    { node: 'markdown', value: 'first' },
    { node: 'markdown', value: 'second' },
    { node: 'markdown', value: 'third' },
  ] }));
  expect(requests.map(({ source }) => source)).toEqual(['first', 'second', 'third']);
  await act(() => requests[2]!.finish(failed('third failure')));
  await act(() => requests[0]!.finish(fragment('not published yet')));
  expect(screen.queryByText('not published yet')).toBeNull();
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getAllByRole('status')).toHaveLength(3);
  await act(() => requests[1]!.finish(failed(UNSAFE)));
  const alert = screen.getByRole('alert');
  expect(alert.textContent).toBe(`Step 3/children/1/text: Markdown: ${UNSAFE} (line 2, column 4)`);
  expect(alert.querySelector('img')).toBeNull();
  expect(screen.queryByRole('status')).toBeNull();
});

it('keeps an unchanged batch on rebind, clones only current results and clears obsolete markers immediately', async () => {
  const requests = markdownRequests();
  const { rerender } = render(show(markdown, [{ source: 'same' }]));
  rerender(<View view={markdown} records={[{ source: 'same' }]} nowMs={1234} zone={60} />);
  expect(requests.map(({ source }) => source)).toEqual(['same']);
  const original = document.createDocumentFragment();
  const marker = document.createElement('a');
  marker.setAttribute('role', 'link');
  marker.setAttribute('tabindex', '0');
  marker.setAttribute('data-combine-open-url', 'https://example.test/cached');
  marker.textContent = 'old marker';
  original.append(marker);
  await act(() => requests[0]!.finish({ ok: true, fragment: original }));
  const mounted = screen.getByRole('link');
  expect(mounted).not.toBe(marker);
  expect(original.firstChild).toBe(marker);
  mounted.focus();
  rerender(<View view={markdown} records={[{ source: 'same' }]} nowMs={2000} zone={0} />);
  expect(requests).toHaveLength(1);
  expect(screen.getByRole('link')).toBe(mounted);
  expect(document.activeElement).toBe(mounted);
  rerender(show(markdown, [{ source: 'replacement' }]));
  expect(mounted.isConnected).toBe(false);
  expect(screen.getByRole('status').textContent).toBe('Loading Markdown…');
  expect(document.activeElement).not.toBe(screen.getByRole('status'));
  await act(() => requests[1]!.finish(fragment('new content')));
  expect(screen.getByText('new content')).toBeTruthy();
});

it.each([
  ['no Markdown', { node: 'text', value: 'Now plain text' }, 'Now plain text'],
  ['V1 error', { node: 'unknown' }, 'Step 2/node: the view at /node names no node the view language has'],
  ['null', {}, 'Default renderer'],
] as const)('retires the pending batch immediately on transition to %s', async (_label, view, expected) => {
  const requests = markdownRequests();
  const { container, rerender } = render(show(markdown, [{ source: 'old' }]));
  rerender(show(view));
  expect(container.textContent).toBe(expected);
  await act(() => requests[0]!.finish(failed('late failure')));
  expect(container.textContent).toBe(expected);
});

it('rejects both stale success and stale failure for A → B → A, including after unmount', async () => {
  const requests = markdownRequests();
  const draw = (source: string) => show(markdown, [{ source }]);
  const { container, rerender, unmount } = render(draw('A'));
  rerender(draw('B'));
  rerender(draw('A'));
  expect(requests.map(({ source }) => source)).toEqual(['A', 'B', 'A']);
  await act(() => requests[0]!.finish(fragment('stale A')));
  await act(() => requests[1]!.finish(failed('stale B')));
  expect(screen.getByRole('status').textContent).toBe('Loading Markdown…');
  expect(screen.queryByText('stale A')).toBeNull();
  await act(() => requests[2]!.finish(fragment('current A')));
  expect(container.textContent).toBe('current A');
  rerender(draw('removed'));
  unmount();
  await act(() => requests[3]!.finish(fragment('not mounted')));
  expect(container.childNodes).toHaveLength(0);
});

it('leaves a sibling table and its focused open controls usable through pending and successful Markdown', async () => {
  tableViewport();
  const requests = markdownRequests();
  const view = { node: 'stack', children: [{ node: 'table', columns: [
    { label: 'Item', cell: { node: 'text', value: '/item' }, filter: true },
  ] }, markdown] };
  const draw = (source: string) => show(view, [{ source, item: 'row' }]);
  const { rerender } = render(draw('first'));
  const table = await screen.findByRole('grid');
  expect(loadRecordsTable).toHaveBeenCalledTimes(1);
  const open = () => fireEvent.click(screen.getByRole('button', { name: 'Filter Item' }));
  open();
  const dialog = screen.getByRole('dialog');
  const contains = within(dialog).getByRole('searchbox');
  contains.focus();
  fireEvent.input(contains, { target: { value: 'row' } });
  const check = () => {
    expect(screen.getByRole('grid')).toBe(table);
    expect(screen.getByRole('dialog')).toBe(dialog);
    expect(screen.getByText('row', { selector: '.combine-view__text' })).toBeTruthy();
    expect(document.activeElement).toBe(contains);
  };
  await act(() => requests[0]!.finish(fragment('first result')));
  check();
  rerender(draw('second'));
  expect(screen.queryByText('first result')).toBeNull();
  expect(screen.getByText('Loading Markdown…')).toBeTruthy();
  check();
  await act(() => requests[1]!.finish(fragment('second result')));
  check();
  rerender(draw('third'));
  await act(() => requests[2]!.finish(failed('bad third')));
  expect(screen.getByRole('alert').textContent).toContain('bad third');
  expect(table.isConnected).toBe(false);
  expect(dialog.isConnected).toBe(false);
  rerender(show({ node: 'text', value: 'Recovery without Markdown' }));
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getByText('Recovery without Markdown')).toBeTruthy();
});
