import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { View } from '../../../src/renderers/view/View';
import {
  placeViewTooltip, VIEW_TOOLTIP_DELAY_MS, VIEW_TOOLTIP_ID,
} from '../../../src/renderers/view/tooltip';
import type { ViewGestureRequest, ViewInteraction } from '../../../src/renderers/view/viewInteraction';
import { geometry as diffGeometry } from '../../support/viewGeometry';

const HEIGHT = 112;
const ROW = 28;
const RECORDS = [{ t: 'one', at: '2026-12-10T00:00:00Z', tags: ['a', 'b'], url: 'https://example.com' }];

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function show(view: unknown, records: readonly unknown[] = RECORDS) {
  return <View view={view} records={records} nowMs={Date.parse('2026-12-10T00:00:00Z')} zone={0} />;
}

function gestures(selection?: ViewInteraction['selection']) {
  return { enabled: () => true, send: vi.fn<(request: ViewGestureRequest) => void>(), selection };
}

function interactive(view: unknown, records: readonly unknown[], interaction: ViewInteraction) {
  return <View view={view} records={records} nowMs={0} zone={0} interaction={interaction} />;
}

function geometry({ height = HEIGHT, width = 640 } = {}) {
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  const clientSize = (name: 'clientHeight' | 'clientWidth', value: number) => {
    const fallback = Object.getOwnPropertyDescriptor(HTMLElement.prototype, name)
      ?? Object.getOwnPropertyDescriptor(Element.prototype, name);
    vi.spyOn(HTMLElement.prototype, name, 'get').mockImplementation(function (this: HTMLElement) {
      return this.isConnected && this.classList.contains('combine-view__list-scroll')
        ? value : fallback?.get?.call(this);
    });
  };
  clientSize('clientHeight', height);
  clientSize('clientWidth', width);
  const rect = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this.isConnected) {
      if (this.classList.contains('combine-view__list-scroll')) return new DOMRect(0, 0, width, height);
      if (this.classList.contains('combine-view__list-item')) {
        const host = this.parentElement!.parentElement!;
        return new DOMRect(0, parseFloat(this.style.top) - host.scrollTop, width, ROW);
      }
    }
    return rect.call(this);
  });
}

function viewport() {
  const size = { width: 640, height: 120, scroller: 84 };
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (this: HTMLElement) {
    return this.isConnected ? size.width : 0;
  });
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
    if (!this.isConnected) return 0;
    if (this.classList.contains('records-scroller')) return size.scroller;
    return this.classList.contains('combine-view__table') ? size.height : 0;
  });
}

function clipCellsWhen(clipped: (cell: HTMLElement) => boolean) {
  const fallback = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth')!;
  vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockImplementation(function (this: HTMLElement) {
    return this.classList.contains('records-cell') && clipped(this) ? 2000 : fallback.get!.call(this);
  });
}

function clipCells(longText: string) {
  clipCellsWhen((cell) => cell.textContent?.includes(longText) === true);
}

const tooltip = () => document.querySelector<HTMLElement>('.combine-view__tooltip');
const advance = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });
const hover = (element: Element) => fireEvent.mouseOver(element);
const keyboardFocus = (element: HTMLElement) => {
  fireEvent.keyDown(document.body, { key: 'Tab' });
  act(() => element.focus());
};
const q = (selector: string) => document.querySelector<HTMLElement>(selector)!;

async function hoverShows(site: () => Element, text: string) {
  vi.useFakeTimers();
  hover(site());
  advance(VIEW_TOOLTIP_DELAY_MS - 1);
  expect(tooltip()).toBeNull();
  advance(1);
  expect(tooltip()?.textContent).toBe(text);
  expect(site().getAttribute('aria-describedby')).toBe(VIEW_TOOLTIP_ID);
}

interface Site {
  name: string;
  view: unknown;
  records?: readonly unknown[];
  site: string;
  text: string;
  layout?: 'list' | 'table';
}

const piece = (node: string, extra: object) => ({ node, ...extra });
const SITES: Site[] = [
  { name: 'stack', view: { node: 'stack', tooltip: 'Stack {/t}', children: [] }, site: '.combine-view__stack', text: 'Stack one' },
  { name: 'row', view: { node: 'row', tooltip: 'Row {/t}', children: [] }, site: '.combine-view__row', text: 'Row one' },
  {
    name: 'section (collapsible)', view: { node: 'section', title: 'S', tooltip: 'Sec {/t}', children: [] },
    site: 'details.combine-view__section', text: 'Sec one',
  },
  {
    name: 'section', view: { node: 'section', title: 'S', collapsible: false, tooltip: 'Sec {/t}', children: [] },
    site: 'section.combine-view__section', text: 'Sec one',
  },
  {
    name: 'empty',
    view: { node: 'list', item: { node: 'text', value: '/t' }, empty: { node: 'empty', text: 'None', tooltip: 'Nothing yet' } },
    records: [], site: '.combine-view__empty', text: 'Nothing yet', layout: 'list',
  },
  {
    name: 'empty in a field',
    view: {
      node: 'fields',
      fields: [{ label: 'L', value: { node: 'text', value: '/t', empty: { node: 'empty', text: '—', tooltip: 'No value' } } }],
    },
    records: [], site: 'dd .combine-view__empty', text: 'No value',
  },
  {
    name: 'fields',
    view: { node: 'fields', tooltip: 'Fields {/t}', fields: [{ label: 'L', value: { node: 'text', value: '/t' } }] },
    site: 'dl.combine-view__fields', text: 'Fields one',
  },
  {
    name: 'markdown', view: { node: 'markdown', value: 'Body', tooltip: 'Md {/t}' },
    site: '[data-testid="view-markdown"]', text: 'Md one',
  },
  {
    name: 'diff', view: { node: 'diff', patch: '/patch', tooltip: 'Patch {/t}' },
    site: '.combine-view__diff-node', text: 'Patch one',
  },
  {
    name: 'list', view: { node: 'list', tooltip: 'List {/t}', item: { node: 'text', value: '/t' } },
    site: '[data-testid="view-list"]', text: 'List one', layout: 'list',
  },
  {
    name: 'list item row', view: { node: 'list', item: { node: 'text', value: '/t', tooltip: 'Item {/t}' } },
    site: 'li.combine-view__list-item', text: 'Item one', layout: 'list',
  },
  {
    name: 'table',
    view: { node: 'table', tooltip: 'Table {/t}', columns: [{ label: 'T', cell: { node: 'text', value: '/t' } }] },
    site: '[data-testid="view-table"]', text: 'Table one', layout: 'table',
  },
  {
    name: 'table cell',
    view: { node: 'table', columns: [{ label: 'T', cell: { node: 'text', value: '/t', tooltip: 'Cell {/t}' } }] },
    site: '[role="gridcell"] .combine-view__text', text: 'Cell one', layout: 'table',
  },
  { name: 'text', view: piece('text', { value: '/t', tooltip: 'Text {/t}' }), site: '.combine-view__text', text: 'Text one' },
  { name: 'badge', view: piece('badge', { value: '/t', tooltip: 'Badge {/t}' }), site: '.combine-view__badge', text: 'Badge one' },
  {
    name: 'chips', view: piece('chips', { value: '/tags', tooltip: 'Tags {/tags:join}' }),
    site: '.combine-view__chips', text: 'Tags a, b',
  },
  {
    name: 'time', view: piece('time', { value: '/at', format: 'date', tooltip: 'Due {/at:time(date)}' }),
    site: 'time.combine-view__time', text: 'Due 2026-12-10',
  },
  {
    name: 'link', view: piece('link', { label: '/t', url: '/url', tooltip: 'Link {/t}' }),
    site: '.combine-view__link-label', text: 'Link one',
  },
];

async function settle(site: Site) {
  if (site.layout === 'list') geometry();
  if (site.layout === 'table') viewport();
  render(show(site.view, site.records));
  if (site.layout === 'table') await screen.findByRole('grid');
  if (site.name === 'markdown') await waitFor(() => expect(screen.queryByText('Loading Markdown…')).toBeNull());
}

describe('every node kind draws its site', () => {
  it.each(SITES)('$name', async (site) => {
    await settle(site);
    await hoverShows(() => q(site.site), site.text);
  });
});

describe('AC1', () => {
  const link = { node: 'link', label: '/t', url: '/url', tooltip: 'Link {/t}' };

  it('shows a piece tooltip 500 ms after the pointer comes over it, not before', async () => {
    render(show({ node: 'text', value: '/t', tooltip: 'Hi {/t}' }));
    await hoverShows(() => q('.combine-view__text'), 'Hi one');
  });

  it('hides when the pointer leaves, and restores aria-describedby', () => {
    render(show({ node: 'text', value: '/t', tooltip: 'Hi' }));
    const text = q('.combine-view__text');
    text.setAttribute('aria-describedby', 'note');
    vi.useFakeTimers();
    hover(text);
    advance(500);
    expect(text.getAttribute('aria-describedby')).toBe(`note ${VIEW_TOOLTIP_ID}`);
    fireEvent.mouseOut(text, { relatedTarget: null });
    expect(tooltip()).toBeNull();
    expect(text.getAttribute('aria-describedby')).toBe('note');
  });

  it('shows at once on keyboard focus of a link, and focus stays on the link', () => {
    render(interactive(link, RECORDS, gestures()));
    const label = q('.combine-view__link-label');
    keyboardFocus(label);
    expect(tooltip()?.textContent).toBe('Link one');
    expect(document.activeElement).toBe(label);
  });

  it('keyboard focus during a pending hover shows at once', () => {
    render(interactive(link, RECORDS, gestures()));
    const label = q('.combine-view__link-label');
    vi.useFakeTimers();
    hover(label);
    expect(tooltip()).toBeNull();
    keyboardFocus(label);
    expect(tooltip()?.textContent).toBe('Link one');
    advance(500);
    expect(document.querySelectorAll('.combine-view__tooltip')).toHaveLength(1);
  });

  it('keyboard focus describes the focused element and restores its previous value', () => {
    render(interactive(
      { node: 'stack', tooltip: 'Stack {/t}', children: [{ node: 'link', label: 'x', url: '/url' }] },
      RECORDS, gestures(),
    ));
    const label = q('.combine-view__link-label');
    label.setAttribute('aria-describedby', 'note');
    keyboardFocus(label);
    expect(tooltip()?.textContent).toBe('Stack one');
    expect(label.getAttribute('aria-describedby')).toBe(`note ${VIEW_TOOLTIP_ID}`);
    expect(q('.combine-view__stack').hasAttribute('aria-describedby')).toBe(false);
    fireEvent.keyDown(label, { key: 'Escape' });
    expect(label.getAttribute('aria-describedby')).toBe('note');
  });

  it.each([
    ['header button', '.combine-view__diff-header > button'],
    ['more button', '.combine-view__diff-more'],
  ])('T1: a focused diff %s gets literal tooltip text and Escape restores its description', (_name, selector) => {
    diffGeometry();
    const literal = '<b title="tip">https://example.test</b>';
    const filler = '😀'.repeat(999 - literal.length);
    const patch = ['@@ -0,0 +1,600 @@', ...Array<string>(600).fill('+literal')].join('\n');
    render(<>
      <p id="note">Existing description</p>
      {show({ node: 'diff', patch: '/patch', path: '/path', tooltip: '/tip' },
        [{ patch, path: 'src/large.ts', tip: literal + filler + 'cut' }])}
    </>);
    const host = q('.combine-view__diff-node');
    // A large file starts folded.
    fireEvent.click(q('.combine-view__diff-header > button'));
    const control = q(selector);
    control.setAttribute('aria-describedby', 'note');
    keyboardFocus(control);
    const tip = screen.getByRole('tooltip');
    expect(document.activeElement).toBe(control);
    expect(tip.id).toBe(VIEW_TOOLTIP_ID);
    expect(document.getElementById(tip.id)).toBe(tip);
    expect(control.getAttribute('aria-describedby')).toBe(`note ${tip.id}`);
    expect(host.hasAttribute('aria-describedby')).toBe(false);
    expect(tip.textContent).toBe(`${literal}${filler}…`);
    expect([...tip.textContent!]).toHaveLength(1_000);
    expect(tip.childElementCount).toBe(0);
    expect([...host.querySelectorAll('[tabindex="0"]')]).toEqual([screen.getByRole('region', { name: 'Patch: src/large.ts' })]);
    expect(host.querySelectorAll('button')).toHaveLength(2);

    expect(fireEvent.keyDown(control, { key: 'Escape' })).toBe(true);
    expect(screen.queryByRole('tooltip')).toBeNull();
    expect(control.getAttribute('aria-describedby')).toBe('note');
    expect(document.activeElement).toBe(control);
  });

  it('list item row keyboard focus', () => {
    geometry();
    render(show({ node: 'list', item: { node: 'text', value: '/t', tooltip: 'Item {/t}' } }));
    keyboardFocus(q('li.combine-view__list-item'));
    expect(tooltip()?.textContent).toBe('Item one');
  });

  it('section tooltip on summary keyboard focus', () => {
    render(show({ node: 'section', title: 'S', tooltip: 'Sec {/t}', children: [] }));
    keyboardFocus(q('summary'));
    expect(tooltip()?.textContent).toBe('Sec one');
  });

  it('ignores focus that follows a pointer press', () => {
    render(interactive(link, RECORDS, gestures()));
    const label = q('.combine-view__link-label');
    fireEvent.mouseDown(label);
    act(() => label.focus());
    expect(tooltip()).toBeNull();
  });

  it('adds no Tab stops', () => {
    render(show({
      node: 'stack', tooltip: 'S', children: [{ node: 'text', value: '/t', tooltip: 'T' }],
    }));
    expect(q('.combine-view__text').hasAttribute('tabindex')).toBe(false);
    expect(q('.combine-view__stack').hasAttribute('tabindex')).toBe(false);
  });

  it('Escape still clears the selection', () => {
    geometry();
    const interaction = gestures({ pointer: '/t', canClear: () => true });
    render(interactive({ node: 'list', item: { node: 'text', value: '/t', tooltip: 'Item {/t}' } }, RECORDS, interaction));
    const row = q('li.combine-view__list-item');
    keyboardFocus(row);
    expect(tooltip()).not.toBeNull();
    // The collection claims this Escape itself; the tooltip layer must not.
    fireEvent.keyDown(row, { key: 'Escape' });
    expect(tooltip()).toBeNull();
    expect(interaction.send).toHaveBeenCalledWith({ kind: 'clear_selection', trigger: { kind: 'key', key: 'Escape' } });
  });

  it('does not consume Escape', () => {
    render(interactive(link, RECORDS, gestures()));
    const label = q('.combine-view__link-label');
    keyboardFocus(label);
    expect(fireEvent.keyDown(label, { key: 'Escape' })).toBe(true);
    expect(tooltip()).toBeNull();
  });

  it('a pointer press hides it until the pointer leaves', () => {
    render(show({ node: 'stack', tooltip: 'S', children: [{ node: 'text', value: '/t', tooltip: 'T' }] }));
    const text = q('.combine-view__text');
    vi.useFakeTimers();
    hover(text);
    advance(500);
    fireEvent.mouseDown(text);
    expect(tooltip()).toBeNull();
    hover(text);
    advance(1000);
    expect(tooltip()).toBeNull();
    hover(q('.combine-view__stack'));
    advance(500);
    expect(tooltip()?.textContent).toBe('S');
  });

  it('a scroll hides a hover tooltip and keeps a keyboard one', () => {
    render(interactive(link, RECORDS, gestures()));
    const label = q('.combine-view__link-label');
    vi.useFakeTimers();
    hover(label);
    advance(500);
    fireEvent.scroll(document.body);
    expect(tooltip()).toBeNull();
    fireEvent.mouseOut(label, { relatedTarget: null });
    keyboardFocus(label);
    fireEvent.scroll(document.body);
    expect(tooltip()).not.toBeNull();
  });

  it('a scroll clears a keyboard tooltip whose node is no longer shown', () => {
    render(interactive(link, RECORDS, gestures()));
    const label = q('.combine-view__link-label');
    keyboardFocus(label);
    expect(tooltip()).not.toBeNull();
    label.setAttribute('hidden', '');
    fireEvent.scroll(document.body);
    expect(tooltip()).toBeNull();
  });

  it('a keyboard tooltip stays while the pointer hovers another node', () => {
    render(interactive({
      node: 'stack', children: [link, { node: 'text', value: '/t', tooltip: 'Other' }],
    }, RECORDS, gestures()));
    keyboardFocus(q('.combine-view__link-label'));
    vi.useFakeTimers();
    hover(q('.combine-view__text'));
    advance(1000);
    expect(tooltip()?.textContent).toBe('Link one');
  });

  it('innermost site with text wins', () => {
    render(show({ node: 'stack', tooltip: 'Outer', children: [{ node: 'text', value: '/t', tooltip: 'Inner' }] }));
    vi.useFakeTimers();
    hover(q('.combine-view__text'));
    advance(500);
    expect(tooltip()?.textContent).toBe('Inner');
  });

  it('mounts on document.body and positions through CSSOM', () => {
    render(show({ node: 'text', value: '/t', tooltip: 'Hi' }));
    vi.useFakeTimers();
    hover(q('.combine-view__text'));
    advance(500);
    const element = tooltip()!;
    expect(element.parentElement).toBe(document.body);
    expect(element.style.left).toMatch(/px$/);
    expect(element.style.top).toMatch(/px$/);
  });

  it('a removed piece takes its shown tooltip with it while another View stays mounted', () => {
    const other = render(show({ node: 'text', value: '/t', tooltip: 'Other' }));
    const { container, rerender } = render(show({
      node: 'stack', children: [{ node: 'text', value: '/t', tooltip: 'Hi' }],
    }));
    vi.useFakeTimers();
    hover(container.querySelector('.combine-view__text')!);
    advance(500);
    expect(tooltip()?.textContent).toBe('Hi');
    // No mouse or focus event follows: the piece's own retirement clears it.
    rerender(show({ node: 'stack', children: [] }));
    expect(container.querySelector('.combine-view__text')).toBeNull();
    expect(tooltip()).toBeNull();
    expect(other.container.querySelector('.combine-view__text')).not.toBeNull();
  });

  it('removes the tooltip when the View unmounts', () => {
    const { unmount } = render(show({ node: 'text', value: '/t', tooltip: 'Hi' }));
    vi.useFakeTimers();
    hover(q('.combine-view__text'));
    advance(500);
    expect(tooltip()).not.toBeNull();
    unmount();
    expect(tooltip()).toBeNull();
  });
});

describe('a tooltip-only change keeps the element', () => {
  const link = (tooltip: string) => ({ node: 'link', label: '/t', url: '/url', tooltip });

  it('a focused link keeps focus and its open tooltip takes the new text', () => {
    const interaction = gestures();
    const { rerender } = render(interactive(link('Old {/t}'), RECORDS, interaction));
    const label = q('.combine-view__link-label');
    keyboardFocus(label);
    expect(tooltip()?.textContent).toBe('Old one');
    rerender(interactive(link('New {/t}'), RECORDS, interaction));
    expect(q('.combine-view__link-label')).toBe(label);
    expect(document.activeElement).toBe(label);
    expect(tooltip()?.textContent).toBe('New one');
    expect(label.getAttribute('aria-describedby')).toBe(VIEW_TOOLTIP_ID);
  });

  it('a focused link in an interactive table cell keeps focus and its open tooltip takes the new text', async () => {
    viewport();
    const interaction = gestures();
    const table = (tooltip: string) => ({ node: 'table', columns: [{ label: 'L', cell: link(tooltip) }] });
    const { rerender } = render(interactive(table('Old {/t}'), RECORDS, interaction));
    const label = await screen.findByRole('link', { name: 'one' });
    const row = q('[role="row"][data-position]');
    keyboardFocus(label);
    expect(tooltip()?.textContent).toBe('Old one');
    rerender(interactive(table('New {/t}'), RECORDS, interaction));
    expect(q('[role="row"][data-position]')).toBe(row);
    expect(screen.getByRole('link', { name: 'one' })).toBe(label);
    expect(document.activeElement).toBe(label);
    expect(tooltip()?.textContent).toBe('New one');
  });
});

describe('AC2', () => {
  const view = { node: 'text', value: '/t', tooltip: '/m' };

  it('a markup-looking value shows as text, with no elements', () => {
    const unsafe = '<img src=x onerror=alert(1)>';
    render(show(view, [{ t: 'x', m: unsafe }]));
    vi.useFakeTimers();
    hover(q('.combine-view__text'));
    advance(500);
    const element = tooltip()!;
    expect(element.textContent).toBe(unsafe);
    expect(element.childNodes).toHaveLength(1);
    expect(element.firstChild?.nodeType).toBe(Node.TEXT_NODE);
    expect(element.querySelector('img')).toBeNull();
  });

  it('cuts text over 1,000 code points to 999 and …', () => {
    render(show(view, [{ t: 'x', m: '😀'.repeat(1001) }]));
    vi.useFakeTimers();
    hover(q('.combine-view__text'));
    advance(500);
    expect([...tooltip()!.textContent!]).toHaveLength(1000);
    expect(tooltip()!.textContent!.endsWith('…')).toBe(true);
    expect(tooltip()!.textContent!.startsWith('😀'.repeat(999))).toBe(true);
  });

  it('empty bound text shows no tooltip', () => {
    render(show(view, [{ t: 'x', m: '' }]));
    vi.useFakeTimers();
    hover(q('.combine-view__text'));
    advance(1000);
    expect(tooltip()).toBeNull();
  });
});

describe('AC3', () => {
  const LONG = 'a very long value';
  const records = [{ t: LONG, tags: ['p', 'q'] }];
  const column = (cell: object) => ({ node: 'table', columns: [{ label: 'T', cell }] });

  async function cellShows(view: unknown, rows: readonly unknown[], expected: string | null) {
    viewport();
    clipCells(LONG);
    render(show(view, rows));
    await screen.findByRole('grid');
    vi.useFakeTimers();
    hover(q('[role="gridcell"] > *'));
    advance(500);
    if (expected === null) expect(tooltip()).toBeNull();
    else expect(tooltip()?.textContent).toBe(expected);
  }

  async function cellHover(view: unknown, rows: readonly unknown[], clipped: (cell: HTMLElement) => boolean) {
    viewport();
    clipCellsWhen(clipped);
    render(show(view, rows));
    await screen.findByRole('grid');
    vi.useFakeTimers();
  }

  it('a clipped text cell shows its full text', () => cellShows(column({ node: 'text', value: '/t' }), records, LONG));
  it('a cell that fits shows none', () => cellShows(column({ node: 'text', value: '/t' }), [{ t: 'short' }], null));
  it('a clipped chips cell shows its chips joined by ", "', () => cellShows(
    column({ node: 'chips', value: '/tags' }), [{ tags: [LONG, 'q'] }], `${LONG}, q`,
  ));
  it("the cell piece's own tooltip wins over the full value", () => cellShows(
    column({ node: 'text', value: '/t', tooltip: 'Own' }), records, 'Own',
  ));
  it('a cell tooltip that binds to empty falls back to the full value', () => cellShows(
    column({ node: 'text', value: '/t', tooltip: '{/missing}' }), records, LONG,
  ));

  it('hovering the gridcell itself, padding included, shows the default, not the table tooltip', async () => {
    await cellHover({ ...column({ node: 'text', value: '/t' }), tooltip: 'Table' }, records, () => true);
    hover(q('[role="gridcell"]'));
    advance(500);
    expect(tooltip()?.textContent).toBe(LONG);
    // The whole cell is the default's node, so the gridcell names it.
    expect(q('[role="gridcell"]').getAttribute('aria-describedby')).toBe(VIEW_TOOLTIP_ID);
    expect(q('[role="gridcell"] > *').hasAttribute('aria-describedby')).toBe(false);
    fireEvent.mouseOut(q('[role="gridcell"]'), { relatedTarget: null });
    expect(q('[role="gridcell"]').hasAttribute('aria-describedby')).toBe(false);
  });

  describe("the table's fallback tooltip over fitting cells", () => {
    const fallback = { ...column({ node: 'text', value: '/t' }), tooltip: 'Table' };
    const cells = () => [...document.querySelectorAll<HTMLElement>('[role="gridcell"]')];

    async function fallbackShown(rows: readonly unknown[], clipped: (cell: HTMLElement) => boolean = () => false) {
      await cellHover(fallback, rows, clipped);
      hover(cells()[0]!);
      advance(500);
      expect(tooltip()?.textContent).toBe('Table');
    }

    it('moving to another fitting cell keeps it shown with no gap', async () => {
      await fallbackShown([{ t: 'a' }, { t: 'b' }]);
      const shown = tooltip();
      hover(cells()[1]!.firstElementChild!);
      expect(tooltip()).toBe(shown);
      advance(250);
      expect(tooltip()).toBe(shown);
      advance(750);
      expect(tooltip()).toBe(shown);
      expect(shown?.textContent).toBe('Table');
    });

    it("after Escape, another fitting cell doesn't bring it back until the pointer leaves the table", async () => {
      await fallbackShown([{ t: 'a' }, { t: 'b' }]);
      fireEvent.keyDown(document.body, { key: 'Escape' });
      expect(tooltip()).toBeNull();
      hover(cells()[1]!);
      advance(1000);
      expect(tooltip()).toBeNull();
      hover(cells()[0]!.firstElementChild!);
      advance(1000);
      expect(tooltip()).toBeNull();
      fireEvent.mouseOut(cells()[0]!, { relatedTarget: null });
      hover(cells()[1]!);
      advance(500);
      expect(tooltip()?.textContent).toBe('Table');
    });

    it('Escape, then leaving the window directly, ends the dismissal', async () => {
      await fallbackShown([{ t: 'a' }, { t: 'b' }]);
      fireEvent.keyDown(document.body, { key: 'Escape' });
      expect(tooltip()).toBeNull();
      fireEvent.mouseOut(cells()[0]!, { relatedTarget: null });
      hover(cells()[1]!);
      advance(499);
      expect(tooltip()).toBeNull();
      advance(1);
      expect(tooltip()?.textContent).toBe('Table');
    });

    it('keyboard focus on a fitting link keeps its tooltip over a pending cell check', async () => {
      viewport();
      clipCells(LONG);
      const view = { ...column({ node: 'link', label: '/t', url: '/url' }), tooltip: 'Table' };
      render(interactive(view, [{ t: 'a' }, { t: LONG }, { t: 'b' }], gestures()));
      const label = await screen.findByRole('link', { name: 'b' });
      vi.useFakeTimers();
      hover(cells()[0]!);
      advance(500);
      expect(tooltip()?.textContent).toBe('Table');
      // The pointer moves onto a clipped cell, whose own check would show its default at 500 ms.
      hover(cells()[1]!);
      advance(100);
      keyboardFocus(label);
      expect(tooltip()?.textContent).toBe('Table');
      advance(400);
      expect(tooltip()?.textContent).toBe('Table');
      advance(1000);
      expect(tooltip()?.textContent).toBe('Table');
      expect(label.getAttribute('aria-describedby')).toBe(VIEW_TOOLTIP_ID);
      expect(cells()[1]!.hasAttribute('aria-describedby')).toBe(false);
      expect(document.activeElement).toBe(label);
    });

    it("moving to a cell that is clipped when its delay ends shows that cell's default", async () => {
      let clipping = false;
      await fallbackShown([{ t: 'short' }, { t: LONG }], (cell) => clipping && cell.textContent?.includes(LONG) === true);
      hover(cells()[1]!);
      expect(tooltip()?.textContent).toBe('Table');
      clipping = true;
      advance(500);
      expect(tooltip()?.textContent).toBe(LONG);
      expect(cells()[1]!.getAttribute('aria-describedby')).toBe(VIEW_TOOLTIP_ID);
    });
  });

  it("an authored cell tooltip still wins when the gridcell is hovered", async () => {
    await cellHover(column({ node: 'text', value: '/t', tooltip: 'Own' }), records, () => true);
    hover(q('[role="gridcell"]'));
    advance(500);
    expect(tooltip()?.textContent).toBe('Own');
  });

  it('a cell that becomes clipped during the delay shows its full value at 500 ms', async () => {
    let clipped = false;
    await cellHover(column({ node: 'text', value: '/t' }), records, () => clipped);
    hover(q('[role="gridcell"]'));
    advance(250);
    clipped = true;
    advance(249);
    expect(tooltip()).toBeNull();
    advance(1);
    expect(tooltip()?.textContent).toBe(LONG);
  });

  it('a cell clipped at entry that fits by 500 ms shows nothing', async () => {
    let clipped = true;
    await cellHover(column({ node: 'text', value: '/t' }), records, () => clipped);
    hover(q('[role="gridcell"] > *'));
    clipped = false;
    advance(1000);
    expect(tooltip()).toBeNull();
  });

  it("over a cell that fits when the delay ends, the table's own tooltip shows", async () => {
    let clipped = true;
    await cellHover({ ...column({ node: 'text', value: '/t' }), tooltip: 'Table' }, records, () => clipped);
    hover(q('[role="gridcell"]'));
    clipped = false;
    advance(500);
    expect(tooltip()?.textContent).toBe('Table');
    // Moving onto the piece inside the same cell keeps it: the cell is still what the pointer is over.
    hover(q('[role="gridcell"] > *'));
    expect(tooltip()?.textContent).toBe('Table');
  });

  it('an open authored tooltip that binds to empty becomes the default and describes the gridcell', async () => {
    viewport();
    clipCells(LONG);
    const view = column({ node: 'text', value: '/t', tooltip: '{/m}' });
    const { rerender } = render(show(view, [{ t: LONG, m: 'Own' }]));
    await screen.findByRole('grid');
    vi.useFakeTimers();
    hover(q('[role="gridcell"]'));
    advance(500);
    const piece = q('[role="gridcell"] > *');
    expect(tooltip()?.textContent).toBe('Own');
    expect(piece.getAttribute('aria-describedby')).toBe(VIEW_TOOLTIP_ID);
    rerender(show(view, [{ t: LONG }]));
    expect(q('[role="gridcell"] > *')).toBe(piece);
    expect(tooltip()?.textContent).toBe(LONG);
    expect(q('[role="gridcell"]').getAttribute('aria-describedby')).toBe(VIEW_TOOLTIP_ID);
    expect(piece.hasAttribute('aria-describedby')).toBe(false);
  });

  it('keyboard focus on a link in a clipped cell shows the full label', async () => {
    viewport();
    clipCells(LONG);
    render(interactive(column({ node: 'link', label: '/t', url: '/url' }), records, gestures()));
    const label = await screen.findByRole('link', { name: LONG });
    keyboardFocus(label);
    expect(tooltip()?.textContent).toBe(LONG);
    expect(document.activeElement).toBe(label);
    expect(label.getAttribute('aria-describedby')).toBe(VIEW_TOOLTIP_ID);
    expect(q('[role="gridcell"]').hasAttribute('aria-describedby')).toBe(false);
    expect(q('[role="gridcell"]').hasAttribute('tabindex')).toBe(false);
  });

  it('the gridcell has no title', async () => {
    viewport();
    render(show(column({ node: 'text', value: '/t' }), records));
    await screen.findByRole('grid');
    expect(q('[role="gridcell"]').hasAttribute('title')).toBe(false);
  });
});

describe('placeViewTooltip', () => {
  const size = { width: 100, height: 20 };
  const view = { width: 400, height: 300 };

  it('below', () => {
    expect(placeViewTooltip({ left: 50, top: 10, bottom: 30 }, size, view)).toEqual({ left: 50, top: 34 });
  });
  it('flips above', () => {
    expect(placeViewTooltip({ left: 50, top: 270, bottom: 290 }, size, view)).toEqual({ left: 50, top: 246 });
  });
  it('clamps right', () => {
    expect(placeViewTooltip({ left: 390, top: 10, bottom: 30 }, size, view).left).toBe(296);
  });
  it('wider than the window', () => {
    expect(placeViewTooltip({ left: 50, top: 10, bottom: 30 }, { width: 500, height: 20 }, view).left).toBe(4);
  });
  it('clamps top', () => {
    expect(placeViewTooltip({ left: 0, top: 5, bottom: 295 }, size, view).top).toBe(4);
  });
});

describe('a newer draw of a list with the focus', () => {
  const paths = ['a', 'b'];
  const focused = new Map();
  // Another View is there throughout, as the newer one is in a panel, which prepares it hidden.
  const draw = (result: number) => (
    <>
      <View key={result} view={{ node: 'list', item: { node: 'text', value: '/t', tooltip: '/t' } }} nowMs={0} zone={0}
        records={paths.map((t) => ({ t }))} sites={{ site: () => undefined, pending: () => null, keyAt: (at) => paths[Number(at.slice(1))]!, focused }} />
      <View key="other" view={{ node: 'text', value: 'other' }} records={[]} nowMs={0} zone={0} />
    </>
  );
  const second = () => document.querySelectorAll<HTMLElement>('.combine-view__list-item')[1]!;

  it('keeps a tooltip dismissed with Escape away, until the focus moves', () => {
    geometry();
    const drawn = render(draw(1));
    keyboardFocus(second());
    expect(tooltip()?.textContent).toBe('b');
    fireEvent.keyDown(second(), { key: 'Escape' });
    for (const result of [2, 3]) {
      drawn.rerender(draw(result));
      expect(document.activeElement).toBe(second());
      expect(tooltip()).toBeNull();
    }
    // Nor does the pointer already on the row bring it back.
    vi.useFakeTimers();
    hover(second());
    advance(VIEW_TOOLTIP_DELAY_MS);
    expect(tooltip()).toBeNull();
    fireEvent.keyDown(second(), { key: 'ArrowUp' });
    expect(tooltip()?.textContent).toBe('a');
  });

  it('keeps one that is shown, and shows none for a clicked row', () => {
    geometry();
    const drawn = render(draw(1));
    keyboardFocus(second());
    drawn.rerender(draw(2));
    expect(tooltip()?.textContent).toBe('b');
    fireEvent.mouseDown(second());
    fireEvent.keyDown(document.body, { key: 'Shift' });
    drawn.rerender(draw(3));
    expect(document.activeElement).toBe(second());
    expect(tooltip()).toBeNull();
  });

  it('keeps a dismissed one away from a pointer that rests on the text of the row, until it moves to another node', () => {
    geometry();
    const text = () => second().querySelector<HTMLElement>('.combine-view__text')!;
    const over = (element: Element, clientX: number) => fireEvent.mouseOver(element, { clientX, clientY: 40 });
    const drawn = render(draw(1));
    over(text(), 10);
    fireEvent.mouseMove(text(), { clientX: 14, clientY: 40 });
    keyboardFocus(second());
    fireEvent.keyDown(second(), { key: 'Escape' });
    vi.useFakeTimers();
    drawn.rerender(draw(2));
    // WebKit says so for the new text, though the pointer hasn't moved.
    over(text(), 14);
    advance(VIEW_TOOLTIP_DELAY_MS);
    expect(tooltip()).toBeNull();
    const other = document.querySelector<HTMLElement>('.combine-view__list-item')!;
    over(other, 20);
    advance(VIEW_TOOLTIP_DELAY_MS);
    expect(tooltip()?.textContent).toBe('a');
  });

  it('shows none for the row that stands in for one that is gone', () => {
    geometry();
    const drawn = render(draw(1));
    keyboardFocus(second());
    expect(tooltip()?.textContent).toBe('b');
    paths.pop();
    try {
      drawn.rerender(draw(2));
      expect(document.activeElement).toBe(document.querySelector('.combine-view__list-item'));
      expect(tooltip()).toBeNull();
    } finally {
      paths.push('b');
    }
  });

  const text = () => second().querySelector<HTMLElement>('.combine-view__text')!;
  /** The pointer over `element`, where it rested or `by` pixels on. */
  const over = (element: Element, by = 0) => fireEvent.mouseOver(element, { clientX: 10 + by, clientY: 40 });

  it.each([
    ['a click', () => fireEvent.mouseDown(text())],
    ['Escape', () => fireEvent.keyDown(document.body, { key: 'Escape' })],
  ])('keeps a tooltip dismissed with %s under the pointer away at every refresh', (_name, dismiss) => {
    geometry();
    const drawn = render(draw(1));
    vi.useFakeTimers();
    over(text());
    advance(VIEW_TOOLTIP_DELAY_MS);
    expect(tooltip()?.textContent).toBe('b');
    dismiss();
    for (const result of [2, 3, 4]) {
      drawn.rerender(draw(result));
      over(text());
      advance(VIEW_TOOLTIP_DELAY_MS);
      expect(tooltip()).toBeNull();
    }
    // A step on the same node, then another node and back.
    over(text(), 1);
    advance(VIEW_TOOLTIP_DELAY_MS);
    expect(tooltip()).toBeNull();
    over(document.querySelector('.combine-view__text')!, 2);
    advance(VIEW_TOOLTIP_DELAY_MS);
    expect(tooltip()?.textContent).toBe('a');
    over(text(), 1);
    advance(VIEW_TOOLTIP_DELAY_MS);
    expect(tooltip()?.textContent).toBe('b');
  });

  it('ends the dismissal under a resting pointer when the focus moves', () => {
    geometry();
    const drawn = render(draw(1));
    vi.useFakeTimers();
    over(text());
    advance(VIEW_TOOLTIP_DELAY_MS);
    fireEvent.keyDown(document.body, { key: 'Escape' });
    drawn.rerender(draw(2));
    keyboardFocus(document.querySelector<HTMLElement>('.combine-view__list-item')!);
    expect(tooltip()?.textContent).toBe('a');
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    over(text());
    advance(VIEW_TOOLTIP_DELAY_MS);
    expect(tooltip()?.textContent).toBe('b');
  });
});
