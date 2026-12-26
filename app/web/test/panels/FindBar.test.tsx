import { act, cleanup, fireEvent, screen } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import type { ThreadSpace } from '../../src/model/panelThreads';
import { keepMarkdownPlaces } from '../../src/panels/markdownReader';
import type { ViewPanelProps } from '../../src/panels/ViewPanel';
import { renderSource } from '../../src/renderers/lazy';
import { ThreadStore } from '../../src/shell/usePanelThreads';
import { putFigure } from '../support/figure';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { LINUX_PLATFORM, setPlatform } from '../support/platform';
import { compareWith } from '../support/textChanges';
import { content, flush, followed, HOST, listed, mountPanel } from '../support/viewPanel';

/** Blocks get their figures by hand here. */
vi.mock('../../src/panels/noteDiagrams', async (original) => {
  const { NoteDiagrams, ...rest } = await original<typeof import('../../src/panels/noteDiagrams')>();
  return {
    ...rest,
    NoteDiagrams: class extends NoteDiagrams {
      override lay(): void {}
      override async prepare(): Promise<void> {}
    },
  };
});

const LINE = 20;
const VIEW = 100;
let scrollTop = 0;

class FakeHighlight extends Set<Range> {
  priority = 0;
  constructor(...ranges: Range[]) {
    super(ranges);
  }
}
let marks: Map<string, FakeHighlight>;
const marked = (name: string) => [...(marks.get(name) ?? [])];

/** Where the view starts in the window, below the tile's bar. */
const TOP = 49;
const COLUMN = 10;

/** The rows of the drawing down the page, and how many 20 px lines each has. */
const rowsDrawn = () => [...document.querySelectorAll('.combine-markdown :is(p, li, pre, tr)')];
const wrapped = (cell: Element) => Math.ceil((cell.textContent ?? '').length / COLUMN);
/** How many lines a drawing is high. */
let drawnLines = 3;
function linesOf(row: Element): number {
  if (row.matches('[data-drawn]')) return drawnLines;
  if (row.nodeName === 'PRE') return (row.textContent ?? '').trimEnd().split('\n').length;
  return row.nodeName === 'TR' ? Math.max(...[...row.children].map(wrapped)) : 1;
}
/** How many lines are above `row`, and in all without one. */
function above(row: Element | null): number {
  let lines = 0;
  for (const other of rowsDrawn()) {
    if (other === row) break;
    lines += linesOf(other);
  }
  return lines;
}

/** The renderer's first load is slow on a busy machine. A wait that ends inside `act` breaks every later test. */
beforeAll(() => renderSource('markdown', 'x'), 60_000);

/**
 * Lines are 20 px high and characters 10 px wide, in a view 100 px high and 500 px wide that starts
 * 49 px down the window. The bar covers the right-hand 200 px of its first line and a half. A table
 * cell wraps at 10 characters and is in the middle of its row. White space alone has no box.
 */
beforeEach(() => {
  scrollTop = 0;
  drawnLines = 3;
  marks = new Map();
  vi.stubGlobal('CSS', { ...globalThis.CSS, highlights: marks });
  vi.stubGlobal('Highlight', FakeHighlight);
  const clamp = (value: number) => Math.max(0, Math.min(value, above(null) * LINE - VIEW));
  const rect = (left: number, top: number, width: number, height: number) =>
    ({ left, top, width, height, right: left + width, bottom: top + height }) as DOMRect;
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) {
    return this.isConnected ? VIEW : 0;
  });
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(() => above(null) * LINE);
  vi.spyOn(Element.prototype, 'scrollTop', 'get').mockImplementation(() => (scrollTop = clamp(scrollTop)));
  vi.spyOn(Element.prototype, 'scrollTop', 'set').mockImplementation((value) => void (scrollTop = clamp(value)));
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this.matches('.view-panel')) return rect(0, TOP, 500, VIEW);
    if (this.matches('.view-panel-find-bar')) return rect(300, TOP, 200, 30);
    const inside = rowsDrawn().filter((row) => this.contains(row));
    const first = inside[0] ?? this.closest('tr');
    if (first === null || first === undefined) return rect(0, TOP - scrollTop, 500, 0);
    const lines = (inside.length === 0 ? [first] : inside).reduce((sum, row) => sum + linesOf(row), 0);
    return rect(0, TOP + above(first) * LINE - scrollTop, 500, lines * LINE);
  });
  // jsdom has no layout of ranges.
  Range.prototype.getBoundingClientRect = function (this: Range) {
    if (this.toString().trim() === '' || this.startContainer.parentElement!.closest('pre[data-drawn]') !== null) return rect(0, 0, 0, 0);
    const parent = this.startContainer.parentElement as Element;
    const row = parent.closest('p, li, pre, tr') as Element;
    const cell = parent.closest('td, th');
    let line = 0;
    if (cell !== null) line = (linesOf(row) - wrapped(cell)) / 2 + Math.floor(this.startOffset / COLUMN);
    else if (row.nodeName === 'PRE') {
      const before = document.createRange();
      before.setStart(row, 0);
      before.setEnd(this.startContainer, this.startOffset);
      line = before.toString().split('\n').length - 1;
    }
    return rect((cell === null ? this.startOffset : this.startOffset % COLUMN) * 10, TOP + (above(row) + line) * LINE - scrollTop, 10, LINE);
  };
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  keepMarkdownPlaces(HOST, '/work', new Set());
  Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const lines = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => `line ${from + i}`);
const doc = (...parts: string[]) => parts.join('\n\n');

async function mount(source: Record<string, string>, props: Partial<ViewPanelProps> = {}) {
  const port = new MemoryPanelPort();
  let revision = '1';
  port.autoAnswer(() => content(revision, source[revision]));
  const panel = mountPanel({ port, entry: listed('1'), render: renderSource, focused: true, ...props });
  const show = async (next: string) => {
    revision = next;
    panel.update({ entry: listed(next) });
    await vi.waitFor(async () => {
      await flush();
      expect(panel.section().getAttribute('data-shown-revision')).toBe(next);
    }, 10_000);
  };
  await show('1');
  return { ...panel, show };
}

const press = (init: KeyboardEventInit = { metaKey: true }) => fireEvent.keyDown(document.activeElement ?? document.body, { key: 'f', ...init });
const input = () => screen.queryByRole<HTMLInputElement>('textbox', { name: 'Find' });
const type = (text: string) => fireEvent.change(input() as HTMLElement, { target: { value: text } });
const key = (name: string, init: KeyboardEventInit = {}) => fireEvent.keyDown(input() as HTMLElement, { key: name, ...init });
const said = () => document.querySelector('.view-panel-find-count')?.textContent;
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
/** The block the current match is in. */
const current = () => marked('combine-find-current')[0]?.startContainer.parentElement?.closest('p, li')?.textContent;
const scroll = (to: number) => {
  scrollTop = to;
  document.querySelector('.view-panel')?.dispatchEvent(new Event('scroll'));
};

describe('opening', () => {
  it('opens on Cmd+F with the focus in it, once, and selects its text when pressed again', async () => {
    await mount({ 1: doc(...lines(1, 9)) });
    expect(input()).toBeNull();
    expect(press()).toBe(false);
    expect(document.activeElement).toBe(input());
    type('line');
    (input() as HTMLInputElement).setSelectionRange(4, 4);
    press();
    expect(screen.getAllByRole('search')).toHaveLength(1);
    expect([input()?.selectionStart, input()?.selectionEnd]).toEqual([0, 4]);
  });

  it('takes Ctrl+F off macOS', async () => {
    setPlatform(LINUX_PLATFORM);
    await mount({ 1: 'text' });
    press({ metaKey: true });
    expect(input()).toBeNull();
    press({ ctrlKey: true });
    expect(input()).not.toBeNull();
  });

  // Row 38.
  it('stays shut, and leaves the key alone, in a panel whose tile has no focus', async () => {
    await mount({ 1: 'text' }, { focused: false });
    expect(press()).toBe(true);
    expect(input()).toBeNull();
  });

  it('stays shut while the keyboard is in another tile, such as a terminal reached with Tab', async () => {
    const panel = await mount({ 1: 'text' });
    panel.view.container.setAttribute('data-tile-id', 'a');
    const terminal = document.createElement('textarea');
    const tile = document.createElement('div');
    tile.setAttribute('data-tile-id', 'b');
    tile.append(terminal);
    document.body.append(tile);
    terminal.focus();
    expect(press()).toBe(true);
    expect(input()).toBeNull();
    expect(document.activeElement).toBe(terminal);
  });

  it.each(['dialog', 'alertdialog'])('stays shut while a %s is open', async (role) => {
    await mount({ 1: 'text' });
    const dialog = document.createElement('div');
    dialog.setAttribute('role', role);
    document.body.append(dialog);
    expect(press()).toBe(true);
    expect(input()).toBeNull();
    dialog.remove();
    press();
    expect(input()).not.toBeNull();
  });

  it('stays shut on a panel with no Markdown text', async () => {
    const fragment = document.createDocumentFragment();
    fragment.append(Object.assign(document.createElement('div'), { className: 'combine-mermaid' }));
    await mount({ 1: 'x' }, { render: () => Promise.resolve({ ok: true, fragment }) });
    press();
    expect(input()).toBeNull();
  });
});

describe('finding', () => {
  it('counts, marks and steps, both ways and past the ends', async () => {
    await mount({ 1: doc('a word', 'Word word', 'none') });
    press();
    expect(said()).toBe('');
    type('word');
    expect(said()).toBe('1 of 3');
    expect(marked('combine-find').map(String)).toEqual(['word', 'Word', 'word']);
    key('Enter');
    expect([said(), current()]).toEqual(['2 of 3', 'Word word']);
    fireEvent.click(button('Next match'));
    fireEvent.click(button('Next match'));
    expect([said(), current()]).toEqual(['1 of 3', 'a word']);
    key('Enter', { shiftKey: true });
    expect(said()).toBe('3 of 3');
    fireEvent.click(button('Previous match'));
    expect(said()).toBe('2 of 3');
    type('words');
    expect(said()).toBe('No matches');
    expect(button('Next match').getAttribute('aria-disabled')).toBe('true');
    expect(marks.size).toBe(0);
  });

  it('leaves the document as it was drawn', async () => {
    const panel = await mount({ 1: doc('some *marked* text', ...lines(1, 9)) });
    const before = panel.content().innerHTML;
    press();
    type('some marked');
    key('Enter');
    expect(said()).toBe('1 of 1');
    expect(panel.content().innerHTML).toBe(before);
  });

  it('starts from the view, and scrolls only to a match that is out of view', async () => {
    await mount({ 1: doc('word first', ...lines(1, 20), 'word second', ...lines(21, 25), 'word third', ...lines(26, 40)) });
    scroll(15 * LINE);
    press();
    expect(scrollTop).toBe(15 * LINE);
    type('w');
    expect(current()).toBe('word second');
    expect(scrollTop).toBe(21 * LINE - 40);
    scroll(18 * LINE);
    type('wo');
    expect([current(), scrollTop]).toEqual(['word second', 18 * LINE]);
    key('Enter');
    expect([current(), scrollTop]).toEqual(['word third', 27 * LINE - 40]);
    key('Enter');
    expect([current(), scrollTop]).toEqual(['word first', 0]);
  });

  it('starts from the first match in view past text with no box, such as line breaks in highlighted code', async () => {
    const code = ['```diff', ...Array.from({ length: 60 }, (_, i) => `+added ${i}`), '```'].join('\n');
    const panel = await mount({ 1: doc('word first', '- **word** list\n  - nested', code, 'word last') });
    expect([...panel.content().querySelectorAll('code')][0]?.childNodes[1]?.textContent).toBe('\n');
    press();
    type('word');
    expect([said(), current(), scrollTop]).toEqual(['1 of 3', 'word first', 0]);
    type('added');
    scroll(40 * LINE);
    type('adde');
    expect(said()).toBe('38 of 60');
  });

  it('starts from the first match in view in a table row taller than the view, whichever cell it is in', async () => {
    // Ten lines of `n word ...`, beside a cell of one line, which is drawn in the middle.
    const long = Array.from({ length: 20 }, (_, i) => `${String(i).padStart(2, '0')} word .`).join(' ').replaceAll('. ', '..');
    for (const [cells, order] of [[`| ${long} | word |`, 'long first'], [`| word | ${long} |`, 'short first']] as const) {
      const panel = await mount({ 1: doc('| a | b |\n| - | - |\n' + cells, 'word after', ...lines(1, 20)) });
      const top = () => (marked('combine-find-current')[0] as Range).getBoundingClientRect().top - TOP;
      for (const line of [0, 4, 8, 14, 18]) {
        // The row is below the head's line.
        scroll((1 + line) * LINE);
        press();
        type('word');
        expect([order, line, top(), scrollTop]).toEqual([order, line, 0, (1 + line) * LINE]);
        key('Escape');
      }
      panel.view.unmount();
    }
  });

  it('looks again from the top edge when the current match no longer matches what is typed', async () => {
    // The short cell is drawn in the middle of the row, so its match is the highest from there on.
    await mount({ 1: doc(`| a | b |\n| - | - |\n| ${'x'.repeat(100)} want | wax |`, 'want after', ...lines(1, 20)) });
    scroll(5 * LINE);
    press();
    type('wa');
    expect(marked('combine-find-current')[0]?.startContainer.textContent).toBe('wax');
    type('wan');
    expect(said()).toBe('1 of 2');
  });

  it('brings a match out from under the bar', async () => {
    await mount({ 1: doc(...lines(1, 9), 'x'.repeat(35) + 'word', ...lines(10, 20)) });
    scroll(9 * LINE);
    press();
    type('word');
    expect(scrollTop).toBe(9 * LINE - 40);
  });

  it('scrolls a long line of code sideways to its match', async () => {
    const panel = await mount({ 1: `- ${'x'.repeat(80)}word` });
    const item = panel.content().querySelector('li') as HTMLElement;
    vi.spyOn(item, 'scrollWidth', 'get').mockReturnValue(840);
    vi.spyOn(item, 'clientWidth', 'get').mockReturnValue(500);
    press();
    type('word');
    expect(item.scrollLeft).toBe(550);
  });

  it('goes on through more matches than it holds at once', async () => {
    // Six to a line, clear of the bar: the stand-in layout takes time by the square of the lines.
    const PER_LINE = 6;
    await mount({ 1: doc(...Array.from({ length: 200 }, () => Array(PER_LINE).fill('word').join(' '))) });
    const blocks = rowsDrawn();
    /** Which of the 1,200 matches is current. */
    const nth = () => {
      const { startContainer, startOffset } = marked('combine-find-current')[0] as Range;
      return blocks.findIndex((block) => block.contains(startContainer)) * PER_LINE + startOffset / 'word '.length;
    };
    scroll(100 * LINE);
    press();
    type('word');
    expect([said(), nth()]).toEqual(['1,000+ matches', 600]);
    expect(marked('combine-find')).toHaveLength(1_000);
    for (let i = 0; i < 599; i += 1) key('Enter');
    expect(nth()).toBe(1_199);
    key('Enter');
    expect(nth()).toBe(0);
    key('Enter', { shiftKey: true });
    expect(nth()).toBe(1_199);
    key('Enter', { shiftKey: true });
    expect(nth()).toBe(1_198);
  });

  it('starts over from the first of all when more matches than it holds are above the view', async () => {
    await mount({ 1: doc(...Array.from({ length: 1_500 }, (_, i) => `word ${i}`), ...lines(1, 60)) });
    scroll(1_550 * LINE);
    press();
    type('word');
    expect([said(), current(), scrollTop]).toEqual(['1,000+ matches', 'word 0', 0]);
    key('Enter', { shiftKey: true });
    expect(current()).toBe('word 1499');
  });

  it('counts and scrolls without the CSS Custom Highlight API', async () => {
    vi.stubGlobal('Highlight', undefined);
    vi.stubGlobal('CSS', undefined);
    await mount({ 1: doc(...lines(1, 20), 'word', ...lines(21, 40)) });
    press();
    type('word');
    expect([said(), scrollTop]).toEqual(['1 of 1', 20 * LINE - 40]);
    key('Escape');
    expect(input()).toBeNull();
  });
});

describe('closing', () => {
  it('gives the focus back on Escape, without scrolling, and takes its marks away', async () => {
    const panel = await mount({ 1: doc('[link](https://example.com/)', 'word') });
    const link = panel.content().querySelector<HTMLElement>('[role="link"]') as HTMLElement;
    link.focus();
    press();
    type('word');
    expect(marks.size).toBe(2);
    const focus = vi.spyOn(link, 'focus');
    key('Escape');
    expect(input()).toBeNull();
    expect(document.activeElement).toBe(link);
    expect(focus).toHaveBeenCalledWith({ preventScroll: true });
    expect(marks.size).toBe(0);
  });

  it('gives the focus back from its Close button, and leaves it where the user has gone since', async () => {
    const panel = await mount({ 1: doc('[one](https://example.com/1) [two](https://example.com/2)') });
    const [one, two] = panel.content().querySelectorAll<HTMLElement>('[role="link"]');
    one?.focus();
    press();
    fireEvent.click(button('Close find'));
    expect(document.activeElement).toBe(one);
    press();
    two?.focus();
    fireEvent.click(button('Close find'));
    expect(document.activeElement).toBe(two);
  });

  it('closes on Escape once the focus is in the document, on a button of the bar, or nowhere', async () => {
    const panel = await mount({ 1: doc('[link](https://example.com/)', 'word'), 2: doc('[link](https://example.com/)', 'gone') });
    const link = panel.content().querySelector<HTMLElement>('[role="link"]') as HTMLElement;
    const escape = () => fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    press();
    link.focus();
    expect(escape()).toBe(false);
    expect(input()).toBeNull();
    expect(document.activeElement).toBe(link);

    press();
    act(() => input()?.blur());
    expect(document.activeElement).toBe(document.body);
    escape();
    expect(input()).toBeNull();
    expect(document.activeElement).toBe(link);

    press();
    type('word');
    button('Next match').focus();
    await panel.show('2');
    expect(said()).toBe('No matches');
    // A disabled button would lose the focus.
    expect(button('Next match').disabled).toBe(false);
    expect(document.activeElement).toBe(button('Next match'));
    escape();
    expect(input()).toBeNull();
  });

  it('takes no Escape from another tile, the rail, a menu that used it or a dialog', async () => {
    const panel = await mount({ 1: 'word' });
    panel.view.container.setAttribute('data-tile-id', 'a');
    const elsewhere = document.createElement('div');
    elsewhere.innerHTML = '<div data-tile-id="b"><textarea></textarea></div><button>rail</button>';
    document.body.append(elsewhere);
    press();
    for (const target of elsewhere.querySelectorAll('textarea, button')) {
      expect(fireEvent.keyDown(target, { key: 'Escape' })).toBe(true);
    }
    const menu = (event: KeyboardEvent) => event.preventDefault();
    document.addEventListener('keydown', menu);
    fireEvent.keyDown(document.body, { key: 'Escape' });
    document.removeEventListener('keydown', menu);
    elsewhere.setAttribute('role', 'dialog');
    expect(fireEvent.keyDown(document.body, { key: 'Escape' })).toBe(true);
    expect(input()).not.toBeNull();
  });

  it('leaves Enter and Escape to an input method', async () => {
    await mount({ 1: 'word word' });
    press();
    type('word');
    key('Enter', { isComposing: true });
    key('Escape', { isComposing: true });
    key('Escape', { keyCode: 229 });
    expect(said()).toBe('1 of 2');
  });

  // Row 39.
  it('closes, marks and all, when another tile takes the focus', async () => {
    const panel = await mount({ 1: 'word' });
    press();
    type('word');
    panel.update({ focused: false });
    expect(input()).toBeNull();
    expect(marks.size).toBe(0);
    panel.update({ focused: true });
    expect(input()).toBeNull();
  });

  it('closes when the keyboard goes to another tile, and leaves the focus there', async () => {
    const panel = await mount({ 1: 'word' });
    panel.view.container.setAttribute('data-tile-id', 'a');
    press();
    type('word');
    const other = document.createElement('div');
    other.setAttribute('data-tile-id', 'b');
    other.innerHTML = '<textarea></textarea>';
    document.body.append(other);
    act(() => other.querySelector('textarea')?.focus());
    expect(input()).toBeNull();
    expect(marks.size).toBe(0);
    expect(document.activeElement?.nodeName).toBe('TEXTAREA');
  });
});

// Row 37.
describe('a new revision while it is open', () => {
  const list = (...items: string[]) => items.map((item) => `- ${item}`).join('\n');

  it('finds the matches again and keeps the current one while its block stays, scrolling nothing', async () => {
    const items = [...lines(1, 9), 'word one', 'word two', 'word three', ...lines(10, 20)];
    const panel = await mount({
      1: list(...items),
      2: list('word zero', ...items),
      3: list('word zero', ...items.filter((item) => item !== 'word two')),
    });
    press();
    type('word');
    key('Enter');
    expect([said(), current()]).toEqual(['2 of 3', 'word two']);
    scroll(0);

    // The whole list is drawn anew: the block is known by what it says.
    await panel.show('2');
    expect([said(), current()]).toEqual(['3 of 4', 'word two']);
    expect(marked('combine-find')).toHaveLength(4);
    expect(marked('combine-find').every((range) => range.startContainer.isConnected)).toBe(true);
    expect(scrollTop).toBe(0);

    await panel.show('3');
    expect([said(), current()]).toEqual(['3 of 3', 'word three']);
    expect(scrollTop).toBe(0);
    expect(document.activeElement).toBe(input());
  });

  it('27: Comment is there with threads only, and off without a match', async () => {
    const plain = await mount({ 1: doc('a word') });
    press();
    expect(screen.queryByRole('button', { name: 'Comment' })).toBeNull();
    plain.view.unmount();
    const store = new ThreadStore(new MemoryPanelPort());
    const offered: ThreadSpace = {
      terminals: [], agents: [], session: { connectionNumber: '1' as DecimalU64, instance: 'core' }, instance: 'core', lastAgent: null,
    };
    await mount({ 1: doc('a word here', 'and a word there') }, { threads: { store, space: () => offered } });
    const comment = () => store.entry({ hostId: HOST, path: '/work' }, 'p').comment;
    press();
    type('none');
    expect(button('Comment').getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(button('Comment'), { detail: 1 });
    expect(comment()).toBeNull();
    type('word');
    key('Enter');
    expect(button('Comment').getAttribute('aria-disabled')).not.toBe('true');
    fireEvent.click(button('Comment'), { detail: 0 });
    expect(comment()).toMatchObject({ by: 'key', anchor: { type: 'passage', start: 3, end: 3, text: 'word' } });
    // Find's marks lie over the comment's.
    expect(marked('combine-find-current').map(String)).toEqual(['word']);
    expect(marks.get('combine-comment-picked')!.priority).toBeLessThan(marks.get('combine-find')!.priority);
  });

  it('keeps the current match when words are added to its paragraph', async () => {
    const panel = await mount({ 1: doc('word word word', 'word'), 2: doc('word word word more', 'word') });
    press();
    type('word');
    key('Enter');
    key('Enter');
    expect(said()).toBe('3 of 4');
    await panel.show('2');
    expect(said()).toBe('3 of 4');
  });

  it('keeps the block being read, and says when there are no matches left', async () => {
    const panel = await mount({ 1: doc(...lines(1, 20), 'word'), 2: doc('new', ...lines(1, 20)), 3: doc('word', ...lines(1, 20)) });
    press();
    type('word');
    scroll(5 * LINE);
    await panel.show('2');
    expect([said(), marks.size, scrollTop]).toEqual(['No matches', 0, 6 * LINE]);
    await panel.show('3');
    expect([said(), current(), scrollTop]).toEqual(['1 of 1', 'word', 6 * LINE]);
  });
});

describe('501, 6: a document with Mermaid blocks', () => {
  const chart = (label: string) => `\`\`\`mermaid\nflowchart TD\n  A[${label}] --> B\n\`\`\``;
  const put = (state: 'code' | 'drawn' = 'drawn') => act(() => { for (const pre of document.querySelectorAll('pre')) putFigure(pre, state); });
  const found = () => [...document.querySelectorAll('pre')].map((pre) => pre.getAttribute('data-find'));

  it('finds a word of a label in the hidden source, outlines its drawing, and counts in order', async () => {
    const panel = await mount({ 1: doc('a word', chart('word'), ...lines(1, 9), chart('other'), chart('the word'), 'word'), 2: doc('a word', chart('word'), 'x') });
    put();
    press();
    type('word');
    expect([said(), found()]).toEqual(['1 of 4', ['match', null, 'match']]);
    key('Enter');
    expect([said(), found(), scrollTop]).toEqual(['2 of 4', ['current', null, 'match'], 0]);
    key('Enter');
    // It is brought to the middle of the view, by its drawing's box.
    expect([said(), found(), scrollTop]).toEqual(['3 of 4', ['match', null, 'current'], 16 * LINE - 20]);
    await panel.show('2');
    // The match went with its block, and the search is at the first in view again.
    expect([said(), found()]).toEqual(['1 of 2', ['match']]);
    key('Enter');
    expect([said(), found()]).toEqual(['2 of 2', ['current']]);
    key('Escape');
    expect(found()).toEqual([null]);
  });

  it('starts with a drawing at the top edge of the view', async () => {
    await mount({ 1: doc('word', chart('word'), 'word', ...lines(1, 20)) });
    put();
    scroll(2 * LINE);
    press();
    type('word');
    expect([said(), found(), scrollTop]).toEqual(['2 of 3', ['current'], 0]);
    key('Escape');
    // Past it.
    scroll(4 * LINE);
    press();
    type('word');
    expect(said()).toBe('3 of 3');
  });

  it('stays in a drawing that is higher than the view, and shows the top of one that is out of it', async () => {
    drawnLines = 12;
    await mount({ 1: doc('first', chart('word word'), ...lines(1, 20)) });
    put();
    press();
    type('word');
    expect([said(), scrollTop]).toEqual(['1 of 2', LINE]);
    scroll(5 * LINE);
    key('Enter');
    expect([said(), scrollTop]).toEqual(['2 of 2', 5 * LINE]);
    scroll(15 * LINE);
    key('Enter');
    expect([said(), scrollTop]).toEqual(['1 of 2', LINE]);
  });

  it('comments on the word, and marks a drawing that comes later', async () => {
    const store = new ThreadStore(new MemoryPanelPort());
    const space: ThreadSpace = { terminals: [], agents: [], session: { connectionNumber: '1' as DecimalU64, instance: 'c' }, instance: 'c', lastAgent: null };
    await mount({ 1: doc('first', chart('Load it')) }, { threads: { store, space: () => space } });
    put('code');
    press();
    type('load');
    expect(found()).toEqual([null]);
    put();
    expect(found()).toEqual(['current']);
    fireEvent.click(button('Comment'));
    expect(store.entry({ hostId: HOST, path: '/work' }, 'p').comment!.anchor).toMatchObject({ text: 'Load', start: 5, end: 5 });
  });
});

it('380, 15: finds today’s text alone, across what is gone, and keeps the match when the marks come and go', async () => {
  const panel = await mount({ 1: doc('one line here', 'a new line here', 'last') });
  panel.update({ entry: followed('1') });
  await vi.waitFor(async () => { await flush(); expect(document.querySelector('.combine-markdown')).not.toBeNull(); });
  press();
  type('new line');
  expect([said(), current()]).toEqual(['1 of 1', 'a new line here']);
  compareWith(panel.port, doc('gone new line', 'one line here', 'a new old line here', 'last'));
  await vi.waitFor(async () => { await flush(); expect(document.querySelectorAll('.combine-removed')).toHaveLength(2); });
  expect([said(), marked('combine-find-current').map(String)]).toEqual(['1 of 1', ['new old line']]);
  type('gone');
  expect(said()).toBe('No matches');
  type('line');
  expect(said()).toBe('1 of 2');
  key('Enter');
  expect(marked('combine-find-current')[0]!.startContainer.parentElement!.closest('p')!.textContent).toBe('a new old line here');
  compareWith(panel.port, null);
  await flush();
  expect([said(), current()]).toEqual(['2 of 2', 'a new line here']);
});
