import { act, cleanup, fireEvent, render, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, TermId } from '../../src/model/ids';
import { passageAt } from '../../src/model/passage';
import type { PanelDraft, PanelRequest, PanelThread, PartAnchor, PassageAnchor, ThreadMessage, ThreadSpace } from '../../src/model/panelThreads';
import type { PanelEntry } from '../../src/model/panels';
import { MarkdownDrawing } from '../../src/panels/drawing';
import { FIGURE_EVENT } from '../../src/panels/figure';
import { tint } from '../../src/panels/highlights';
import { keepMarkdownPlaces } from '../../src/panels/markdownReader';
import { usePassageComments } from '../../src/panels/usePassageComments';
import type { ViewPanelProps } from '../../src/panels/ViewPanel';
import { renderSource } from '../../src/renderers/lazy';
import { type ShellThreads, ThreadStore } from '../../src/shell/usePanelThreads';
import { stubCanvas } from '../support/canvas';
import { FIGURE_STATES, putFigure } from '../support/figure';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { keepFileChanges } from '../../src/panels/fileBase';
import { compareWith } from '../support/textChanges';
import { content, flush, followed, HOST, listed, mountPanel } from '../support/viewPanel';

/** Blocks get their figures by hand here, but for a test that asks for the real ones. */
const real = vi.hoisted(() => ({ diagrams: false }));
vi.mock('../../src/panels/noteDiagrams', async (original) => {
  const { NoteDiagrams, ...rest } = await original<typeof import('../../src/panels/noteDiagrams')>();
  return {
    ...rest,
    NoteDiagrams: class extends NoteDiagrams {
      override lay(...laid: Parameters<InstanceType<typeof NoteDiagrams>['lay']>): void {
        if (real.diagrams) super.lay(...laid);
      }
      override async prepare(...asked: Parameters<InstanceType<typeof NoteDiagrams>['prepare']>): Promise<void> {
        if (real.diagrams) await super.prepare(...asked);
      }
    },
  };
});

const LINE = 20;
const VIEW = 200;
/** Where the view starts in the window. */
const TOP = 49;
const SPACE = { hostId: HOST, path: '/work' };
const T8 = 'hc:t8' as TermId;
const AGENT = { terminal: T8, app: 'codex' };

class FakeHighlight extends Set<Range> {
  priority = 0;
  constructor(...ranges: Range[]) {
    super(ranges);
  }
}
let marked: Map<string, FakeHighlight>;
let scrollTop = 0;
let cardHeight = 100;
/** Where the parts of a diagram start, and how high each is. */
let partTop = 0;
let partHeight = 30;
/** Where the box of a wide diagram ends, as it is scrolled. */
let chartRight = 500;
let resize: (() => void)[] = [];

const rows = () => [...document.querySelectorAll('.combine-markdown :is(p, h1, li, pre, tr)')];
const rect = (left: number, top: number, width: number, height: number) =>
  ({ left, top, width, height, right: left + width, bottom: top + height }) as DOMRect;
const parts = () => [...document.querySelectorAll('.pele-node[data-id], .pele-cluster[data-id]')];
const pageHeight = () => Math.max(VIEW, rows().length * LINE, parts().length === 0 ? 0 : 1_000);

/** Each block is one line of 20 px, in a view 200 px high, and characters are 10 px wide. */
beforeEach(() => {
  scrollTop = 0;
  cardHeight = 100;
  [partTop, partHeight] = [0, 30];
  chartRight = 500;
  resize = [];
  marked = new Map();
  vi.stubGlobal('CSS', { ...globalThis.CSS, highlights: marked });
  vi.stubGlobal('Highlight', FakeHighlight);
  vi.stubGlobal('ResizeObserver', class {
    constructor(private readonly run: () => void) {}
    observe() { if (!resize.includes(this.run)) resize.push(this.run); }
    unobserve() {}
    disconnect() { resize = resize.filter((run) => run !== this.run); }
  });
  const height = (of: Element) => (of.matches('.panel-comments-card')
    ? Math.min(cardHeight, Number.parseInt((of as HTMLElement).style.maxHeight || '9999', 10)) : of.matches('.panel-comments') ? pageHeight() : of.matches('.panel-comments-add') ? 28 : VIEW);
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) { return height(this); });
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) { return height(this); });
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(function (this: Element) {
    return this.matches('.panel-comments-card') ? cardHeight : pageHeight();
  });
  vi.spyOn(Element.prototype, 'scrollTop', 'get').mockImplementation(() => scrollTop);
  vi.spyOn(Element.prototype, 'scrollTop', 'set').mockImplementation((top) => {
    scrollTop = Math.max(0, Math.min(top, pageHeight() - VIEW));
  });
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this.matches('.view-panel')) return rect(0, TOP, 500, VIEW);
    if (this.matches('pre .combine-mermaid')) return rect(0, TOP - scrollTop, chartRight, 100);
    const nth = parts().indexOf(this);
    if (nth >= 0) return rect(50, TOP + partTop + nth * 2 * LINE - scrollTop, 100, partHeight);
    const at = rows().indexOf(this);
    return at < 0 ? rect(0, TOP - scrollTop, 500, pageHeight()) : rect(0, TOP + at * LINE - scrollTop, 500, LINE);
  });
  Range.prototype.getBoundingClientRect = function (this: Range) {
    // Hidden text has no box.
    if (this.startContainer.parentElement!.closest('pre[data-drawn]') !== null) return rect(0, 0, 0, 0);
    const [at, end] = [this.startContainer, this.endContainer].map((node) => rows().indexOf(node.parentElement!.closest('p, h1, li, pre, tr')!)) as [number, number];
    return rect(this.startOffset * 10, TOP + at * LINE - scrollTop, this.toString().length * 10, (end - at + 1) * LINE);
  };
});
afterEach(() => {
  // The next press, which ends what is left of the last one.
  fireEvent.mouseDown(document.body, { detail: 1 });
  act(() => { document.getSelection()?.removeAllRanges(); });
  cleanup();
  keepMarkdownPlaces(HOST, '/work', new Set());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
});

const TEXT = ['# Plan', 'One two three.', 'Four five six.', 'Seven eight nine.', ...Array.from({ length: 16 }, (_, i) => `Filler ${i}.`)].join('\n\n');

/** The comment on `words` of `source`. */
async function on(source: string, words: string, file: string | null = null): Promise<PassageAnchor> {
  const outcome = await renderSource('markdown', source);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const { drawn: note } = new MarkdownDrawing(outcome.fragment.firstElementChild!, outcome.lines ?? [], file, '');
  const start = note!.text.indexOf(words);
  return passageAt(note!, start, start + words.length)!;
}

const user = (text: string): ThreadMessage => ({ from: 'user', text, atMs: 1, queuedMs: 1, delivery: 'sent' });
const agent = (kind: 'reply' | 'question' | 'done', text: string): ThreadMessage => ({ from: 'agent', text, atMs: 2, kind, by: AGENT });
const sent = (id: string, phase: PanelRequest['phase'], anchor: PassageAnchor | PartAnchor, ...answers: ThreadMessage[]): PanelRequest => ({
  id: id as DecimalU64, origin: 'user', reached: true, phase, progress: null, messages: [user(`Comment ${id}`), ...answers],
  createdMs: 1, updatedMs: 2, anchor,
});
const draft = (id: string, anchor: PassageAnchor | PartAnchor): PanelDraft =>
  ({ id: id as DecimalU64, text: `Draft ${id}`, anchor, createdMs: 1, updatedMs: 1 });

const offered: ThreadSpace = {
  terminals: [{ id: T8, state: 'running', agent: { state: 'working', word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64 } }],
  agents: [{ id: T8, name: 'codex' }],
  session: { connectionNumber: '1' as DecimalU64, instance: 'core' }, instance: 'core', lastAgent: null,
};

async function mount(source = TEXT, over: Partial<ViewPanelProps> = {}, entry: PanelEntry = listed('1')) {
  const port = new MemoryPanelPort();
  const store = new ThreadStore(port);
  const threads: ShellThreads = { store, space: () => offered };
  let now = { revision: 1, source };
  port.autoAnswer(() => content(String(now.revision), now.source));
  const panel = mountPanel({ port, threads, render: renderSource, entry, ...over });
  const drawn = () => vi.waitFor(async () => {
    await flush();
    expect(panel.section().getAttribute('data-shown-revision')).toBe(String(now.revision));
  }, 10_000);
  await drawn();
  return {
    port, store, panel,
    entry: () => store.entry(SPACE, 'p'),
    async push(requests: PanelRequest[], drafts: PanelDraft[] = []) {
      const thread: PanelThread = { agent: AGENT, hold: null, otherApp: null, requests, drafts };
      act(() => store.receive({ kind: 'thread', hostId: HOST, nativeSession: '1' as DecimalU64, space: '/work', panel: 'p', thread }));
      await flush();
    },
    async revise(next: string, entryOf: (revision: string) => PanelEntry = listed) {
      now = { revision: now.revision + 1, source: next };
      panel.update({ entry: entryOf(String(now.revision)) });
      await drawn();
    },
  };
}

const marks = () => [...document.querySelectorAll<HTMLElement>('.panel-comments-mark')];
const tops = () => marks().map((mark) => Number.parseInt(mark.style.top, 10) / LINE);
const states = () => marks().map((mark) => mark.dataset.state);
const card = () => document.querySelector<HTMLElement>('.panel-comments-card');
const add = () => document.querySelector<HTMLElement>('.panel-comments-add');
const tinted = (name = 'combine-comment') => [...(marked.get(name) ?? [])].map(String);
const block = (text: string) => rows().find((row) => row.textContent!.startsWith(text))!;
const click = (element: Element, detail = 1) => fireEvent.click(element, { detail });

/** Without a press or a key, as from the Edit menu. */
function select(from: Node, start: number, to: Node, end: number): void {
  act(() => {
    document.getSelection()!.setBaseAndExtent(from, start, to, end);
    document.dispatchEvent(new Event('selectionchange'));
  });
}
const text = (words: string) => block(words).firstChild!;

describe('18, 20: the button on a selection', () => {
  it('is there for a selection in the document, and not for a blank one or one that leaves it', async () => {
    await mount();
    expect(add()).toBeNull();
    select(text('One'), 4, text('Four'), 4);
    expect(add()!.textContent).toBe('Comment');
    // Under the end of the selection.
    expect(add()!.style.top).toBe(`${3 * LINE + 4}px`);
    select(text('One'), 3, text('One'), 4);
    expect(add()).toBeNull();
    const outside = document.createElement('p');
    outside.textContent = 'outside';
    document.body.append(outside);
    select(text('One'), 4, outside.firstChild!, 3);
    expect(add()).toBeNull();
    outside.remove();
    select(text('One'), 4, text('One'), 7);
    act(() => { document.getSelection()!.removeAllRanges(); document.dispatchEvent(new Event('selectionchange')); });
    expect(add()).toBeNull();
  });

  it('is there for a selection that a triple click ends after the document, in the comments’ layer', async () => {
    const app = await mount();
    for (const end of ['.panel-comments', '.view-panel-page']) {
      select(text('Filler 15.'), 0, document.querySelector(end)!, end === '.panel-comments' ? 0 : 1);
      click(add()!);
      expect(app.entry().comment!.anchor).toMatchObject({ text: 'Filler 15.', after: '' });
      act(() => { document.getSelection()!.removeAllRanges(); });
    }
    // Past marks, which can't be selected, it ends at the first character of the thread.
    const thread = document.createElement('p');
    thread.textContent = 'Working';
    document.body.append(thread);
    select(text('Filler 15.'), 0, thread.firstChild!, 0);
    expect(add()).not.toBeNull();
    select(text('Filler 15.'), 0, thread.firstChild!, 1);
    expect(add()).toBeNull();
    thread.remove();
  });

  it('is away while Shift is held, unless it has the focus, as the selection may go on under it', async () => {
    await mount();
    select(text('One'), 4, text('One'), 7);
    fireEvent.keyDown(document.body, { key: 'Shift', shiftKey: true });
    expect(add()!.hasAttribute('data-away')).toBe(true);
    fireEvent.keyUp(document.body, { key: 'Shift', shiftKey: false });
    expect(add()!.hasAttribute('data-away')).toBe(false);
  });

  it('is under what is selected, above it when only that is in view, and beside the pointer', async () => {
    const app = await mount();
    const section = app.panel.section();
    const at = () => [add()!.style.top, add()!.style.left];
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockImplementation(function (this: HTMLElement) { return this.matches('.panel-comments-add') ? 80 : 500; });
    const pick = (words: string, x: number, y: number) => {
      fireEvent.mouseDown(section, { detail: 1 });
      select(text(words), 0, text(words), words.length);
      fireEvent.mouseUp(section, { clientX: x, clientY: y });
      return vi.waitFor(() => expect(add()).not.toBeNull());
    };
    const words = 'Filler 5.';
    const row = rows().findIndex((each) => each.textContent!.startsWith(words));
    scrollTop = 100;
    await pick(words, 200, TOP + 5);
    expect(at()).toEqual([`${(row + 1) * LINE + 4}px`, '10px']);
    // The line at the view's end.
    scrollTop = (row + 1) * LINE - VIEW;
    await pick(words, 200, TOP + 5);
    expect(at()).toEqual([`${row * LINE - 4 - 28}px`, '0px']);
    // The pointer is where the button would be, with no room on its left.
    await pick(words, 40, TOP + VIEW - LINE - 20);
    expect(at()).toEqual([`${row * LINE - 4 - 28}px`, '48px']);
    // A key that changes the selection forgets the pointer.
    fireEvent.keyDown(section, { key: 'ArrowRight' });
    select(text(words), 0, text(words), 5);
    expect(at()[1]).toBe('0px');
  });

  it('takes no click that ends a triple click', async () => {
    const app = await mount();
    select(text('One'), 4, text('One'), 7);
    click(add()!, 3);
    expect(app.entry().open).toBe(false);
    click(add()!);
    expect(app.entry().open).toBe(true);
  });

  it('acts once for a double click, whose second half reaches nothing', async () => {
    const app = await mount();
    select(text('One'), 4, text('One'), 7);
    click(add()!);
    expect(app.entry().open).toBe(true);
    const reached = vi.fn();
    document.body.addEventListener('mousedown', reached);
    // It is on the text that was under the button.
    expect(fireEvent.mouseDown(block('Four'), { detail: 2 })).toBe(false);
    expect(fireEvent.click(block('Four'), { detail: 2 })).toBe(false);
    expect(reached).not.toHaveBeenCalled();
    // A new press is one again, and so is a double click after it.
    expect(fireEvent.mouseDown(block('Four'), { detail: 1 })).toBe(true);
    expect(fireEvent.mouseDown(block('Four'), { detail: 2 })).toBe(true);
    document.body.removeEventListener('mousedown', reached);
  });

  it('waits until the pointer is up', async () => {
    await mount();
    fireEvent.mouseDown(block('One'));
    select(text('One'), 4, text('One'), 7);
    expect(add()).toBeNull();
    fireEvent.mouseUp(block('One'));
    await flush();
    expect(add()).not.toBeNull();
  });

  it('is not there offline, with no session, without threads or on a diagram', async () => {
    const app = await mount();
    select(text('One'), 4, text('One'), 7);
    app.panel.update({ connected: false });
    expect(add()).toBeNull();
    app.panel.update({ connected: true });
    // One that stood before isn't known to be the user's words still.
    expect(add()).toBeNull();
    select(text('One'), 4, text('One'), 8);
    expect(add()).not.toBeNull();
    cleanup();
    await mount(TEXT, { threads: undefined });
    select(text('One'), 4, text('One'), 7);
    expect(document.querySelector('.panel-comments')).toBeNull();
    expect(document.querySelector('[data-comments]')).toBeNull();
  });

  it('opens the box on the words, and the selection is cleared', async () => {
    const app = await mount();
    select(text('One'), 4, text('Four'), 4);
    // The press itself leaves the selection and the focus alone.
    expect(fireEvent.mouseDown(add()!)).toBe(false);
    click(add()!);
    expect(app.entry()).toMatchObject({
      open: true, comment: { by: 'pointer', id: null, anchor: { type: 'passage', file: null, start: 3, end: 5, text: 'two three.\nFour' } },
    });
    expect(add()).toBeNull();
    expect(document.getSelection()!.isCollapsed).toBe(true);
    expect(tinted('combine-comment-picked')).toEqual(['two three.\nFour']);
  });

  it('names the project file, by the lines of the drawing', async () => {
    const file = (revision: string): PanelEntry => {
      const entry = listed(revision) as Extract<PanelEntry, { kind: 'listed' }>;
      return { ...entry, summary: { ...entry.summary, file: { path: 'docs/plan.md' } } } as PanelEntry;
    };
    const app = await mount(TEXT, {}, file('1'));
    select(text('Seven'), 0, text('Seven'), 5);
    click(add()!);
    expect(app.entry().comment!.anchor).toMatchObject({ file: 'docs/plan.md', start: 7, end: 7 });
    // 29: the file is gone, and what is drawn of it can still be commented on and placed.
    const missing = (revision: string): PanelEntry => {
      const entry = file(revision) as Extract<PanelEntry, { kind: 'listed' }>;
      return { ...entry, summary: { ...entry.summary, file: { path: 'docs/plan.md', problem: 'not_found' } } } as PanelEntry;
    };
    app.panel.update({ entry: missing('1') });
    await flush();
    await app.push([], [draft('1', await on(TEXT, 'Four', 'docs/plan.md'))]);
    expect(marks()).toHaveLength(1);
    expect(app.store.place(SPACE, 'p', await on(TEXT, 'Four', 'docs/plan.md'))).toMatchObject({ at: 'here', start: 5 });
    select(text('One'), 0, text('One'), 3);
    expect(add()).not.toBeNull();
  });
});

describe('501: a document with Mermaid blocks', () => {
  const CHART = '```mermaid\nflowchart TD\n  A[One two] --> B\n```';
  const NOTE = ['Above it.', CHART, 'Below it.', 'One two three.'].join('\n\n');
  const pres = () => [...document.querySelectorAll('pre')];
  const put = (state: (typeof FIGURE_STATES)[number] = 'drawn') => act(() => { for (const pre of pres()) putFigure(pre, state); });
  const outlined = () => [...document.querySelectorAll<HTMLElement>('.panel-comments-outline')].map(({ style, dataset }) => [(Number.parseInt(style.top, 10) - 4) / LINE, dataset.look]);
  /** What the button would comment on, by pressing it. */
  const picked = (app: Awaited<ReturnType<typeof mount>>) => {
    if (add() === null) return null;
    click(add()!);
    const { anchor } = app.entry().comment!;
    act(() => { app.store.leave(SPACE, 'p', null); });
    return (anchor as PassageAnchor).text;
  };

  it('2: comments before, after, in and across a block keep their places in all it can show', async () => {
    const app = await mount(NOTE);
    const [before, inside, across, after] = await Promise.all(['Above it', 'A[One', 'it.\nflowchart TD\n  A[One two] --> B\n\nBelow', 'Below it'].map((words) => on(NOTE, words)));
    const all = [before, inside, across, after].map((anchor, i) => draft(String(i + 1), anchor!));
    await app.push([], all);
    const places = () => all.map(({ anchor }) => app.store.place(SPACE, 'p', anchor));
    const before_ = places();
    expect(before_.map((place) => place?.at)).toEqual(['here', 'here', 'here', 'here']);
    for (const state of FIGURE_STATES) {
      put(state);
      expect([state, places(), tops()]).toEqual([state, before_, [0, 1, 2]]);
      // A new revision looks for them again.
      await app.revise(`${NOTE}\n\n${state}`);
      put(state);
      expect([state, places()]).toEqual([state, before_]);
    }
  });

  it('3: words of the text that a label has too are never placed on the diagram', async () => {
    const app = await mount(NOTE);
    put();
    const words = await on(NOTE, 'One two', null);
    // The ones in the text, not those in the source.
    const outcome = await renderSource('markdown', NOTE);
    if (!outcome.ok) throw new Error(outcome.error.message);
    const { drawn } = new MarkdownDrawing(document.querySelector('.combine-markdown')!, outcome.lines!, null, '');
    const at = drawn!.text.lastIndexOf('One two');
    const text = passageAt(drawn!, at, at + 7)!;
    expect(words.only.text).toBe(false);
    await app.push([], [draft('1', text)]);
    expect(app.store.place(SPACE, 'p', text)).toMatchObject({ at: 'here', start: 10 });
    await app.revise(NOTE.replace('One two three.', 'Four five six.'));
    put();
    expect(app.store.place(SPACE, 'p', text)?.at).not.toBe('here');
    expect(tops()).not.toContain(1);
  });

  it.each([
    ['across it', 'Above', 0, 'Below', 5, 'Above it.\nflowchart TD\n  A[One two] --> B\n\nBelow'],
    // A triple click above it ends at the start of what is below.
    ['from above it to the start of what is below', 'Above', 0, 'Below', 0, 'Above it.'],
    ['from the end of what is above it', 'Above', 9, 'Below', 5, 'Below'],
    ['of the block alone', 'Above', 9, 'Below', 0, null],
  ])('4: a selection %s', async (_name, from, start, to, end, words) => {
    const app = await mount(NOTE);
    put();
    select(text(from), start, text(to), end);
    expect(picked(app)).toBe(words);
  });

  it('4: a selection that ends or starts in the drawing, and one over what is shown as source', async () => {
    const app = await mount(NOTE);
    put();
    const label = pres()[0]!.querySelector('text')!.firstChild!;
    select(text('Above'), 6, label, 3);
    expect(picked(app)).toBe('it.');
    select(label, 3, text('Below'), 5);
    expect(picked(app)).toBe('Below');
    put('source');
    select(text('Above'), 6, text('Below'), 0);
    expect(picked(app)).toBe('it.\nflowchart TD\n  A[One two] --> B');
  });

  it('4: two blocks in a row at the end are cut off together, and are nothing on their own', async () => {
    const app = await mount(['Above it.', CHART, CHART].join('\n\n'));
    put();
    select(text('Above'), 0, document.querySelector('.panel-comments')!, 0);
    expect(picked(app)).toBe('Above it.');
    select(pres()[0]!, 0, document.querySelector('.panel-comments')!, 0);
    expect(add()).toBeNull();
  });

  it('4: the button is under what is left of the selection', async () => {
    await mount(NOTE);
    put();
    select(text('Above'), 0, text('Below'), 0);
    expect(add()!.style.top).toBe(`${LINE + 4}px`);
  });

  it('5: a comment on hidden source has its mark beside the drawing and an outline, and is tinted when the source shows', async () => {
    const app = await mount(NOTE);
    await app.push([], [draft('1', await on(NOTE, 'A[One')), draft('2', await on(NOTE, 'Below'))]);
    put('code');
    expect(outlined()).toEqual([]);
    put();
    expect([tops(), outlined()]).toEqual([[1, 2], [[1, 'comment']]]);
    expect(tinted()).toEqual(['A[One', 'Below']);
    click(marks()[0]!);
    expect(outlined()).toEqual([[1, 'picked']]);
    put('source');
    expect([tops(), outlined()]).toEqual([[1, 2], []]);
    put();
    expect(outlined()).toEqual([[1, 'picked']]);
  });

  it('4: the button goes when a drawing comes over what is selected', async () => {
    await mount(NOTE);
    put('source');
    const code = pres()[0]!.querySelector('code')!.firstChild!;
    select(code, 0, code, 9);
    expect(add()).not.toBeNull();
    put();
    expect(add()).toBeNull();
  });

  it('4: a figure that comes right after a revision is shown finds the button at the new drawing', async () => {
    const order: string[] = [];
    vi.stubGlobal('ResizeObserver', class {
      observe(): void { order.push('later'); }
      unobserve(): void {}
      disconnect(): void {}
    });
    const app = await mount(NOTE);
    select(text('Above'), 0, text('Above'), 5);
    const root = document.querySelector('.combine-markdown')!;
    const listen = root.addEventListener.bind(root);
    vi.spyOn(root, 'addEventListener').mockImplementation(((type: string, ...rest: [EventListener]) => {
      if (type === FIGURE_EVENT) order.push('figure');
      listen(type, ...rest);
    }) as never);
    order.length = 0;
    await app.revise(`${NOTE}\n\nMore.`);
    // It listens in the commit itself. The size is watched after it, which can be after the first figure.
    expect(order.indexOf('figure')).toBe(0);
    expect(order.lastIndexOf('figure')).toBeLessThan(order.indexOf('later'));
  });

  it('5: the block’s own button shows the source and the tint, and the drawing and the outline again', async () => {
    real.diagrams = true;
    const app = await mount(NOTE);
    real.diagrams = false;
    await vi.waitFor(() => expect(pres()[0]!.hasAttribute('data-drawn')).toBe(true), 10_000);
    await app.push([], [draft('1', await on(NOTE, 'A[One'))]);
    expect(outlined()).toEqual([[1, 'comment']]);
    const button = pres()[0]!.querySelector('button')!;
    click(button);
    expect(outlined()).toEqual([]);
    click(button);
    expect(outlined()).toEqual([[1, 'comment']]);
  });
});

describe('501: comments on a part of a diagram in a document', () => {
  const long = (words: string) => `${words} ${'and so on '.repeat(7)}`.trim();
  const chart = (...rows: string[]) => ['```mermaid', 'flowchart TD', ...rows, '```'].join('\n');
  const LOAD = chart('  A[Load] --> B{Retry?}', '  subgraph S[Store]', '  B', '  end');
  const KEEP = chart('  A[Open] --> B[Keep]');
  const doc = (...blocks: string[]) => blocks.join('\n\n');
  const PLAN = doc(long('Plan.'), LOAD, long('How it is kept.'), KEEP, long('The end.'));
  const pre = (nth: number) => document.querySelectorAll('.combine-markdown pre')[nth]!;
  const part = (nth: number, id: string) => pre(nth).querySelector(`[data-id="${id}"]`)!;
  const inside = (nth: number, id: string) => part(nth, id).querySelector('text')!;
  const at = (nth: number, id: string) => parts().indexOf(part(nth, id)) * 2;
  const lines = (look: string) => [...document.querySelectorAll<HTMLElement>(`.panel-comments-outline[data-look="${look}"]`)]
    .map(({ style }) => Number.parseInt(style.top, 10) / LINE);
  const settled = (states: readonly boolean[]) => vi.waitFor(async () => {
    await flush();
    expect([...document.querySelectorAll('.combine-markdown pre')].map((each) => each.hasAttribute('data-drawn'))).toEqual(states);
  }, 10_000);
  type App = Awaited<ReturnType<typeof mount>>;
  const open = async (source = PLAN, states = [true, true], over: Partial<ViewPanelProps> = {}, entry?: PanelEntry) => {
    stubCanvas();
    real.diagrams = true;
    const app = await mount(source, over, entry);
    await settled(states);
    return app;
  };
  const revise = async (app: App, source: string, states: readonly boolean[], entryOf?: typeof followed) => {
    await app.revise(source, entryOf);
    await settled(states);
  };
  /** Picks a part, opens the box on it and closes that. */
  const pick = (app: App, nth: number, id: string): PartAnchor => {
    click(inside(nth, id));
    click(add()!);
    const { anchor } = app.entry().comment!;
    act(() => { app.store.leave(SPACE, 'p', null); });
    return anchor as PartAnchor;
  };
  const place = (app: App, anchor: PartAnchor) => app.store.place(SPACE, 'p', anchor);
  afterEach(() => { real.diagrams = false; keepFileChanges(HOST, '/work', new Set()); });

  it('a click picks a node or a group of the diagram it is in, with that block’s lines', async () => {
    const app = await open();
    fireEvent.mouseOver(inside(1, 'B'));
    expect([lines('over'), add()]).toEqual([[at(1, 'B')], null]);
    fireEvent.mouseOver(block('Plan.'));
    expect(lines('over')).toEqual([]);
    expect(pick(app, 1, 'B')).toMatchObject({
      type: 'part', kind: 'node', id: 'B', text: 'Keep', lost: false,
      note: { file: null, start: 14, end: 15, once: true, between: true, alone: false, relabelled: false },
    });
    click(part(0, 'S').querySelector('rect')!);
    expect(lines('picked')).toEqual([at(0, 'S')]);
    click(add()!);
    expect(app.entry().comment!.anchor).toMatchObject({ kind: 'group', id: 'S', note: { start: 4, end: 8, alone: true } });
    expect(lines('picked')).toEqual([at(0, 'S')]);
  });

  it('a press in a drawing lets the selection go, and one elsewhere the picked part', async () => {
    await open();
    select(text('Plan.'), 0, text('Plan.'), 4);
    expect(add()).not.toBeNull();
    fireEvent.mouseDown(inside(0, 'A'));
    act(() => { document.dispatchEvent(new Event('selectionchange')); });
    fireEvent.mouseUp(inside(0, 'A'));
    click(inside(0, 'A'));
    expect([document.getSelection()!.isCollapsed, lines('picked')]).toEqual([true, [at(0, 'A')]]);
    expect(document.querySelectorAll('.panel-comments-add')).toHaveLength(1);
    // The start of another selection in the document.
    fireEvent.mouseDown(block('Plan.'));
    expect([add(), lines('picked')]).toEqual([null, []]);
    // And the block's own button picks nothing.
    click(inside(0, 'A'));
    fireEvent.mouseDown(pre(0).querySelector('button')!);
    click(pre(0).querySelector('button')!);
    expect(add()).toBeNull();
  });

  it('stays on its own block when that moves, is edited or is copied, and is lost when the block goes', async () => {
    const app = await open();
    const anchor = pick(app, 0, 'B');
    await app.push([], [draft('1', anchor)]);
    expect([tops(), lines('comment')]).toEqual([[at(0, 'B')], [at(0, 'B')]]);
    expect(place(app, anchor)).toEqual({ at: 'here', start: 4, end: 8 });
    await revise(app, doc(long('Top.'), KEEP, long('How it loads.'), LOAD), [true, true]);
    expect([tops(), place(app, anchor)]).toEqual([[at(1, 'B')], { at: 'here', start: 11, end: 15 }]);
    await revise(app, PLAN.replace('Retry?', 'Again?').replace('A[Load]', 'A[Load it]'), [true, true]);
    expect([tops(), place(app, anchor)]).toEqual([[at(0, 'B')], { at: 'here', start: 4, end: 8, label: 'Again?' }]);
    click(marks()[0]!);
    expect(card()!.textContent).toContain('You · node B, "Retry?"Now "Again?"Not sent');
    await revise(app, doc(LOAD, long('A copy of it.'), PLAN), [true, true, true]);
    expect([tops(), place(app, anchor)]).toEqual([[at(1, 'B')], { at: 'here', start: 14, end: 18 }]);
    await revise(app, doc(long('Plan.'), long('How it is kept.'), KEEP, long('The end.')), [true]);
    expect([marks(), place(app, anchor)]).toEqual([[], { at: 'lost' }]);
  });

  it('is at the block while that shows its source, or can’t be drawn', async () => {
    const app = await open();
    const anchor = pick(app, 0, 'B');
    await app.push([], [draft('1', anchor)]);
    const row = () => rows().indexOf(pre(0));
    const around = () => [...document.querySelectorAll<HTMLElement>('.panel-comments-outline')].map(({ style }) => Number.parseInt(style.top, 10));
    click(pre(0).querySelector('button')!);
    expect([tops(), around(), place(app, anchor)]).toEqual([[row()], [row() * LINE + 4], { at: 'here', start: 4, end: 8 }]);
    click(pre(0).querySelector('button')!);
    expect([tops(), lines('comment')]).toEqual([[at(0, 'B')], [at(0, 'B')]]);
    await revise(app, PLAN.replace('A[Load] -->', 'A[Load -->'), [false, true]);
    expect([tops(), around(), place(app, anchor)]).toEqual([[row()], [row() * LINE + 4], { at: 'undrawn', start: 4, end: 8 }]);
    await revise(app, PLAN, [true, true]);
    expect([tops(), place(app, anchor)]).toEqual([[at(0, 'B')], { at: 'here', start: 4, end: 8 }]);
  });

  it('moves to a drawing that comes after the document', async () => {
    const app = await open();
    const anchor = pick(app, 0, 'B');
    real.diagrams = false;
    await app.push([], [draft('1', anchor)]);
    await revise(app, PLAN.replace('Retry?', 'Again?'), [false, true]);
    expect(place(app, anchor)).toEqual({ at: 'undrawn', start: 4, end: 8 });
    act(() => {
      const figure = document.createElement('div');
      figure.className = 'combine-figure';
      figure.innerHTML = '<div class="combine-mermaid"><svg><g class="pele-node" data-id="B"><text class="pele-label">Again?</text></g></svg></div>';
      pre(0).prepend(figure);
      pre(0).toggleAttribute('data-drawn', true);
      pre(0).dispatchEvent(new CustomEvent(FIGURE_EVENT, { bubbles: true }));
    });
    expect([place(app, anchor), lines('comment')]).toEqual([{ at: 'here', start: 4, end: 8, label: 'Again?' }, [at(0, 'B')]]);
  });

  it('380: stays there with the marks of what changed, beside a comment on words, on and off', async () => {
    const app = await open(PLAN, [true, true], {}, followed('1'));
    const words = await on(PLAN, 'How it is kept.', 'docs/plan.md');
    const source = await on(PLAN, 'B{Retry?}', 'docs/plan.md');
    const [node, group, other] = [pick(app, 0, 'B'), pick(app, 0, 'S'), pick(app, 1, 'B')];
    const all: readonly (PartAnchor | PassageAnchor)[] = [node, group, other, words, source];
    await app.push([], all.map((anchor, i) => draft(String(i + 1), anchor)));
    const places = () => all.map((anchor) => app.store.place(SPACE, 'p', anchor));
    const before = places();
    expect(before.every((one) => one?.at === 'here')).toBe(true);
    // One diagram was another, one is gone, and so is a line of text.
    const GONE = chart('  A[Load] --> B{Gone?}');
    const old = doc(long('Plan.'), GONE, LOAD.replace('Load', 'Fetch'), long('Before.'), long('How it was kept.'), KEEP, long('The end.'));
    const shown = () => [...document.querySelectorAll('.combine-markdown pre')].filter((one) => one.closest('.combine-removed') === null);
    const lined = () => [...document.querySelectorAll<HTMLElement>('.panel-comments-outline[data-look="comment"]')]
      .map(({ style }) => Number.parseInt(style.top, 10) / LINE).sort((a, b) => a - b);
    const boxes = () => [[0, 'B'], [0, 'S'], [1, 'B']]
      .map(([nth, id]) => parts().indexOf(shown()[nth as number]!.querySelector(`[data-id="${id}"]`)!) * 2);
    for (const on of [true, false, true]) {
      compareWith(app.port, on ? old : null);
      await vi.waitFor(async () => {
        await flush();
        expect(document.querySelectorAll('.combine-removed pre, pre.combine-removed').length > 0).toBe(on);
      });
      expect(places()).toEqual(before);
      expect(lined()).toEqual(expect.arrayContaining(boxes()));
      expect(new Set(marks().flatMap((mark) => mark.dataset.commentMark!.split(' ')))).toEqual(new Set(['1', '2', '3', '4', '5']));
      const again = shown()[0]!.querySelector('[data-id="B"] text')!;
      click(again);
      click(add()!);
      expect(app.entry().comment!.anchor).toMatchObject({ ...node, note: { start: node.note!.start, end: node.note!.end } });
      act(() => { app.store.leave(SPACE, 'p', null); });
    }
  });

  it('380: moves to a drawing that comes with the marks', async () => {
    const app = await open(PLAN, [true, true], {}, followed('1'));
    const anchor = pick(app, 0, 'B');
    real.diagrams = false;
    await app.push([], [draft('1', anchor)]);
    const now = PLAN.replace('Retry?', 'Again?');
    await revise(app, now, [false, true], followed);
    expect(place(app, anchor)).toMatchObject({ at: 'undrawn' });
    const figure = document.createElement('div');
    figure.className = 'combine-figure';
    figure.innerHTML = '<div class="combine-mermaid"><svg><g class="pele-node" data-id="B"><text class="pele-label">Again?</text></g></svg></div>';
    // It is there before the page is told, and the marks come in between.
    pre(0).prepend(figure);
    pre(0).toggleAttribute('data-drawn', true);
    compareWith(app.port, PLAN);
    await vi.waitFor(async () => { await flush(); expect(document.querySelectorAll('.combine-removed').length).toBeGreaterThan(0); });
    act(() => { pre(0).dispatchEvent(new CustomEvent(FIGURE_EVENT, { bubbles: true })); });
    expect(place(app, anchor)).toMatchObject({ at: 'here', label: 'Again?' });
  });

  it('has its line only as far as a wide diagram shows it, and follows its scrolling', async () => {
    const app = await open();
    await app.push([], [draft('1', pick(app, 0, 'B'))]);
    const width = () => [...document.querySelectorAll<HTMLElement>('.panel-comments-outline')].map(({ style }) => Number.parseInt(style.width, 10));
    const scroll = (right: number) => {
      chartRight = right;
      fireEvent.scroll(pre(0).querySelector('.combine-mermaid')!);
    };
    expect(width()).toEqual([100]);
    scroll(90);
    expect(width()).toEqual([40]);
    scroll(50);
    expect([width(), marks().length]).toEqual([[], 1]);
    scroll(500);
    click(inside(0, 'A'));
    expect([add() === null, width()]).toEqual([false, [100, 100]]);
    scroll(50);
    expect([add(), width()]).toEqual([null, []]);
  });

  it('is beside a comment on words of the same block’s source, each with its own line', async () => {
    const app = await open();
    const anchor = pick(app, 0, 'B');
    await app.push([], [draft('1', anchor), draft('2', await on(PLAN, 'Retry?'))]);
    expect(marks().flatMap((mark) => mark.dataset.commentMark!.split(' ')).sort()).toEqual(['1', '2']);
    expect(document.querySelectorAll('.panel-comments-outline')).toHaveLength(2);
    click(pre(0).querySelector('button')!);
    // The words are tinted now, and the part has the whole block.
    expect([tinted(), document.querySelectorAll('.panel-comments-outline').length]).toEqual([['Retry?'], 1]);
  });

  it('the list goes to it, in a document that is a project file too', async () => {
    const entry = listed('1') as Extract<PanelEntry, { kind: 'listed' }>;
    const app = await open(PLAN, [true, true], { entry: { ...entry, summary: { ...entry.summary, file: { path: 'docs/plan.md' } } } });
    const anchor = pick(app, 1, 'B');
    expect(anchor.note!.file).toBe('docs/plan.md');
    partTop = 300;
    act(() => app.store.goTo(SPACE, 'p', anchor));
    expect(scrollTop).toBe(300 + at(1, 'B') * LINE - (VIEW - partHeight) / 2);
  });
});

describe('380, 15: with the marks of what changed', () => {
  const OLD = TEXT.replace('One two three.', 'Gone before.\n\nOne two and three.').replace('Seven', 'Gone after.\n\nSeven').replace('Filler 2.', 'Filler too 2.');
  afterEach(() => keepFileChanges(HOST, '/work', new Set()));
  const gone = () => [...document.querySelectorAll('.combine-removed')].map((piece) => piece.textContent);
  /** Turned on, once the marks are there. */
  const turnOn = async (app: Awaited<ReturnType<typeof mount>>, before = OLD) => {
    compareWith(app.port, before);
    await vi.waitFor(async () => { await flush(); expect(gone()).not.toEqual([]); });
  };

  it('no comment moves, and its tint is on the same words', async () => {
    const at = [await on(TEXT, 'Plan', 'docs/plan.md'), await on(TEXT, 'two three', 'docs/plan.md'), await on(TEXT, 'three.\nFour', 'docs/plan.md'), await on(TEXT, 'Filler 2.', 'docs/plan.md')];
    const app = await mount(TEXT, {}, followed('1'));
    await app.push(at.map((anchor, i) => sent(String(i + 1), 'waiting', anchor)));
    const places = () => at.map((anchor) => app.store.place(SPACE, 'p', anchor));
    const [before, tints] = [places(), tinted()];
    expect(before.every((place) => JSON.stringify(place).includes('"here"'))).toBe(true);
    await turnOn(app);
    expect(gone()).toEqual(['Gone before.', 'and ', 'Gone after.', 'too ']);
    expect(places()).toEqual(before);
    // The words are in two texts now, with the old ones between them.
    expect(tinted().map((words) => words.replace(/and |too /, ''))).toEqual(tints);
    // Each mark went down with its line.
    expect(tops()).toEqual([0, 2, 8]);
    compareWith(app.port, null);
    await flush();
    expect([gone(), places(), tinted()]).toEqual([[], before, tints]);
  });

  it('a selection has today\u2019s text alone, and one in what is gone has no button', async () => {
    const app = await mount(TEXT, {}, followed('1'));
    await turnOn(app);
    const [before, , after] = [...document.querySelectorAll('.combine-removed')];
    const anchor = () => { click(add()!); return app.entry().comment!.anchor; };
    // Across what is gone.
    select(text('One'), 4, text('Four'), 4);
    expect(anchor()).toMatchObject({ type: 'passage', text: 'two three.\nFour', start: 3, end: 5 });
    // From today's into what is gone, and from there on.
    select(text('Four'), 5, after!.firstChild!, 4);
    expect(anchor()).toMatchObject({ text: 'five six.', start: 5 });
    select(before!.firstChild!, 5, text('One'), 3);
    expect(anchor()).toMatchObject({ text: 'One', start: 3 });
    act(() => { document.getSelection()!.removeAllRanges(); document.dispatchEvent(new Event('selectionchange')); });
    select(before!.firstChild!, 0, before!.firstChild!, 4);
    expect(add()).toBeNull();
  });

  it('a layout right after the marks came, went or changed finds the words', async () => {
    // The old paragraph is still there, so the one with the comment is new, and is first cut at a save.
    const both = TEXT.replace('One two three.', 'One two three.\n\nOne two and three.');
    const app = await mount(both, {}, followed('1'));
    await app.push([sent('1', 'waiting', await on(both, 'three', 'docs/plan.md')), sent('2', 'waiting', await on(both, 'six', 'docs/plan.md'))]);
    const errors: string[] = [];
    const failed = (event: ErrorEvent) => { errors.push(event.message); };
    window.addEventListener('error', failed);
    const page = document.querySelector('.combine-markdown')!;
    let laid = 0;
    // As a page that is laid out before the next task is.
    const seen = new MutationObserver(() => { laid += 1; page.dispatchEvent(new Event('scroll')); });
    seen.observe(page, { childList: true, subtree: true, characterData: true });
    await turnOn(app, OLD.replace('five', 'old'));
    await app.revise(TEXT, followed);
    await app.revise(both, followed);
    compareWith(app.port, null);
    await flush();
    seen.disconnect();
    window.removeEventListener('error', failed);
    expect([gone(), errors]).toEqual([[], []]);
    expect(laid).toBeGreaterThan(3);
  });

  it('a newer revision is marked in the same task, and one that comes back equal has none', async () => {
    const app = await mount(TEXT, {}, followed('1'));
    await turnOn(app, TEXT.replace('five', 'old'));
    expect(gone()).toEqual(['old ']);
    await app.revise(TEXT.replace('two', '2'), followed);
    expect(gone()).toEqual(['two ', 'old ']);
    await app.revise(TEXT.replace('five', 'old'), followed);
    expect(gone()).toEqual([]);
  });
});

describe('comments on a diagram', () => {
  const GRAPH = 'flowchart TD\n  A[Load] --> B{Retry?}\n  subgraph S[Store]\n  B\n  end\n  C[Docs]\n  click C "https://example.com"';
  const node = (id: string, text: string): PartAnchor => ({ type: 'part', kind: 'node', id, text, cut: false, lost: false });
  const part = (id: string) => document.querySelector(`[data-id="${id}"]`)!;
  const inside = (id: string) => part(id).querySelector('text')!;
  const outlines = (look: string) => [...document.querySelectorAll<HTMLElement>(`.panel-comments-outline[data-look="${look}"]`)]
    .map(({ style }) => Number.parseInt(style.top, 10) / LINE);
  /** The line a part is drawn on, by the stub above. */
  const line = (id: string) => parts().indexOf(part(id)) * 2;
  const diagram = (source = GRAPH, over: Partial<ViewPanelProps> = {}) => {
    stubCanvas();
    return mount(source, { render: (_renderer, text, max) => renderSource(text.startsWith('#') ? 'markdown' : 'mermaid', text, max), ...over });
  };

  it('31: a click picks a node or a group, and the button opens the box on it', async () => {
    const app = await diagram();
    fireEvent.mouseOver(inside('B'));
    expect([outlines('over'), outlines('picked'), add()]).toEqual([[line('B')], [], null]);
    fireEvent.mouseLeave(document.querySelector('.combine-mermaid')!);
    expect(outlines('over')).toEqual([]);
    click(inside('B'));
    expect(outlines('picked')).toEqual([line('B')]);
    expect(add()!.textContent).toBe('Comment');
    click(part('S').querySelector('rect')!);
    expect(outlines('picked')).toEqual([line('S')]);
    click(add()!);
    expect(app.entry()).toMatchObject({ open: true, comment: { by: 'pointer', id: null, anchor: { type: 'part', kind: 'group', id: 'S', text: 'Store' } } });
    expect(add()).toBeNull();
    // The box's own.
    expect(outlines('picked')).toEqual([line('S')]);
  });

  it('31: it is let go by a click on empty ground, one outside and Escape, and a new revision keeps it', async () => {
    const app = await diagram();
    for (const letGo of [
      () => click(document.querySelector('.combine-mermaid svg')!),
      () => fireEvent.mouseDown(document.body),
      () => fireEvent.keyDown(document.body, { key: 'Escape' }),
    ]) {
      click(inside('B'));
      expect(add()).not.toBeNull();
      letGo();
      expect([add(), outlines('picked')]).toEqual([null, []]);
    }
    // With the focus in a field, Escape is that field's.
    click(inside('B'));
    const field = document.body.appendChild(document.createElement('input'));
    fireEvent.keyDown(field, { key: 'Escape' });
    expect(add()).not.toBeNull();
    field.remove();
    await app.revise(GRAPH.replace('Load', 'Load it'));
    expect(add()).not.toBeNull();
    await app.revise('flowchart TD\n  A --> C');
    expect([add(), outlines('picked')]).toEqual([null, []]);
  });

  it('31: a click on a link opens it and picks nothing, and neither does the end of a selection', async () => {
    const openUrl = vi.fn(async () => {});
    await diagram(GRAPH, { openUrlPort: { openUrl } });
    fireEvent.mouseOver(inside('C'));
    click(inside('C'));
    expect([openUrl.mock.calls.length, add(), outlines('over')]).toEqual([1, null, []]);
    select(inside('B').firstChild!, 0, inside('B').firstChild!, 3);
    click(inside('B'));
    expect(add()).toBeNull();
  });

  it('nothing can be picked offline or without threads', async () => {
    const app = await diagram();
    click(inside('B'));
    app.panel.update({ connected: false });
    expect(add()).toBeNull();
    click(inside('B'));
    fireEvent.mouseOver(inside('B'));
    expect([add(), outlines('over')]).toEqual([null, []]);
    cleanup();
    await diagram(GRAPH, { threads: undefined });
    expect(document.querySelector('.panel-comments')).toBeNull();
  });

  it('the button of a group that goes on under the view is at the view’s end', async () => {
    partHeight = 400;
    await diagram();
    click(part('S').querySelector('rect')!);
    expect(add()!.style.top).toBe(`${VIEW - 28 - 4}px`);
  });

  it('31: a press on a comment’s mark lets the picked part go', async () => {
    const app = await diagram();
    await app.push([sent('1', 'working', node('B', 'Two'))]);
    click(part('A').querySelector('rect')!);
    expect(add()).not.toBeNull();
    fireEvent.mouseDown(add()!);
    expect(add()).not.toBeNull();
    fireEvent.mouseDown(marks()[0]!);
    click(marks()[0]!);
    expect([add(), card() === null]).toEqual([null, false]);
  });

  it('32: a comment has an outline and a mark, and its card says what its part is called now', async () => {
    const app = await diagram();
    await app.push([sent('2', 'done', node('A', 'Load'), agent('done', 'Renamed.'))], [draft('1', node('B', 'Retry?'))]);
    expect(tops()).toEqual([line('B'), line('A')].sort((a, b) => a - b));
    expect(outlines('comment')).toEqual([line('B')]);
    const mark = marks().find((each) => each.dataset.commentMark === '1')!;
    expect(mark.getAttribute('aria-label')).toBe('Comment on node B, "Retry?", Not sent');
    expect(document.querySelector('.panel-comments')!.getAttribute('aria-label')).toBe('Comments on this diagram');
    click(mark);
    expect([outlines('comment'), outlines('picked')]).toEqual([[], [line('B')]]);
    expect(card()!.textContent).toContain('You · node B, "Retry?"Not sent');
    await app.revise(GRAPH.replace('Retry?', 'Try again?'));
    expect(card()!.textContent).toContain('You · node B, "Retry?"Now "Try again?"Not sent');
    await app.revise('flowchart TD\n  A[Load]');
    expect([marks().length, card()]).toEqual([1, null]);
    expect(app.store.place(SPACE, 'p', node('B', 'Retry?'))).toEqual({ at: 'lost' });
  });

  it('33: a participant drawn twice has two outlines and one mark, at the first', async () => {
    const app = await diagram('sequenceDiagram\n  U->>B: Hello');
    await app.push([], [draft('1', node('U', 'U'))]);
    const at = [...document.querySelectorAll('.pele-node[data-id="U"]')].map((each) => parts().indexOf(each) * 2);
    expect(at).toHaveLength(2);
    expect([outlines('comment'), tops()]).toEqual([at, [Math.min(...at)]]);
  });

  it('34: a revision that can’t be drawn leaves the drawing and its marks', async () => {
    const app = await diagram();
    await app.push([], [draft('1', node('B', 'Retry?'))]);
    await app.revise('not a diagram').catch(() => {});
    expect(document.querySelector('.view-panel-error')).not.toBeNull();
    expect(marks()).toHaveLength(1);
    expect(app.store.place(SPACE, 'p', node('B', 'Retry?'))).toEqual({ at: 'here' });
  });

  it('16: a comment on a text is elsewhere while the panel is a diagram, and one on a part while it is a text', async () => {
    const app = await diagram(TEXT);
    const anchor = await on(TEXT, 'Four');
    await app.push([], [draft('1', anchor), draft('2', node('B', 'Retry?'))]);
    expect(marks().map((each) => each.dataset.commentMark)).toEqual(['1']);
    expect(app.store.place(SPACE, 'p', node('B', 'Retry?'))).toEqual({ at: 'other' });
    await app.revise(GRAPH);
    expect(marks().map((each) => each.dataset.commentMark)).toEqual(['2']);
    expect([app.store.place(SPACE, 'p', anchor), app.store.place(SPACE, 'p', node('B', 'Retry?'))]).toEqual([{ at: 'other' }, { at: 'here' }]);
  });

  it('the list goes to a part that is out of view, and leaves one that is in view', async () => {
    const app = await diagram();
    await app.push([], [draft('1', node('B', 'Retry?'))]);
    partTop = 300;
    act(() => app.store.goTo(SPACE, 'p', node('B', 'Retry?')));
    const top = 300 + line('B') * LINE;
    expect(scrollTop).toBe(top - (VIEW - partHeight) / 2);
    const there = scrollTop;
    act(() => app.store.goTo(SPACE, 'p', node('B', 'Retry?')));
    expect(scrollTop).toBe(there);
  });
});

it('21: a new revision keeps the selection of an unchanged block, and the box keeps its words', async () => {
  const app = await mount();
  select(text('Four'), 0, text('Four'), 4);
  await app.revise(TEXT.replace('One two', 'Above\n\nOne two'));
  expect(add()!.style.top).toBe(`${4 * LINE + 4}px`);
  click(add()!);
  expect(app.entry().comment!.anchor).toMatchObject({ start: 7, text: 'Four' });
  await app.revise(TEXT.replace('Four five six.', 'Gone.'));
  expect(app.entry().comment!.anchor).toMatchObject({ start: 7, text: 'Four' });
});

describe('22: marks and tints', () => {
  it('say what each comment waits for, beside its first line', async () => {
    const app = await mount();
    await app.push([
      sent('1', 'waiting', await on(TEXT, 'two three'), agent('question', 'Which?')),
      sent('2', 'working', await on(TEXT, 'Four')),
      sent('3', 'done', await on(TEXT, 'Seven'), agent('done', 'Did it.')),
      sent('4', 'closed', await on(TEXT, 'Filler 1.')),
    ], [draft('5', await on(TEXT, 'Filler 0.'))]);
    expect(tops()).toEqual([1, 2, 3, 4]);
    expect(states()).toEqual(['asks', 'open', 'done', 'open']);
    expect(marks().map((mark) => mark.getAttribute('aria-label'))).toEqual([
      'Comment on line 3, codex asks', 'Comment on line 5, Working', 'Comment on line 7, Done', 'Comment on line 9, Not sent',
    ]);
    expect(tinted().sort()).toEqual(['Filler 0.', 'Four', 'two three']);
  });

  it('24: comments that start on one line share a mark and a card, one inside another too', async () => {
    const app = await mount();
    await app.push([sent('1', 'done', await on(TEXT, 'One two three.'), agent('done', 'Did it.')), sent('2', 'waiting', await on(TEXT, 'two'), agent('question', 'Which?'))],
      [draft('3', await on(TEXT, 'three'))]);
    expect(marks()).toHaveLength(1);
    expect(marks()[0]!.textContent).toBe('3');
    expect(marks()[0]!.getAttribute('aria-label')).toBe('3 comments on line 3, codex asks');
    expect(states()).toEqual(['asks']);
    expect(tinted()).toEqual(expect.arrayContaining(['two', 'three']));
    click(marks()[0]!);
    expect([...card()!.querySelectorAll('[data-comment]')].map((each) => (each as HTMLElement).dataset.comment)).toEqual(['1', '2', '3']);
    // A finished comment in the card still has the user's words with the answer.
    expect(card()!.textContent).toContain('Comment 1');
    expect(card()!.textContent).toContain('codex: Did it.');
  });

  it('25: a rewritten passage has its mark and says so, a lost one and an undrawn document have none', async () => {
    const source = '# Plan\n\nThe first words, which stay as they are.\n\nWe wait twice.\n\nThe last words, which stay as they are.';
    const app = await mount(source);
    const anchor = await on(source, 'We wait twice.');
    await app.push([sent('1', 'done', anchor, agent('done', 'Said more.'))]);
    await app.revise(source.replace('We wait twice.', 'We wait 1, 2 and 4 s.'));
    expect(tops()).toEqual([2]);
    click(marks()[0]!);
    expect(within(card()!).getByText('Changed since')).toBeTruthy();
    expect(card()!.querySelector('.combine-view__diff-quote')!.textContent).toBe('We wait twice.');
    await app.revise(source.replace('We wait twice.\n\n', ''));
    expect([marks(), app.store.place(SPACE, 'p', anchor)]).toEqual([[], { at: 'lost' }]);
    await app.revise('# Other\n\nNothing of it.');
    expect([marks(), card(), tinted()]).toEqual([[], null, []]);
    expect(app.store.place(SPACE, 'p', anchor)).toEqual({ at: 'lost' });
    app.panel.update({ entry: { kind: 'missing' } as PanelEntry });
    await flush();
    expect(app.store.place(SPACE, 'p', anchor)).toBeNull();
  });
});

describe('515: a selection over text that changed', () => {
  it('has no button until something is selected again, and keeps it where its words stayed', async () => {
    const source = (words: string) => ['Start.', words, 'End.', 'More.'].join('\n\n');
    const app = await mount(source('We wait.'));
    select(text('Start'), 0, text('End'), 4);
    expect(add()).not.toBeNull();
    await app.revise(`${source('We wait.')}\n\nAdded.`);
    expect(add()).not.toBeNull();
    // As long as before, so the selection is at the same offsets.
    await app.revise(source('We stop.'));
    expect(document.getSelection()!.toString()).toContain('We stop.');
    expect(add()).toBeNull();
    act(() => { document.dispatchEvent(new Event('selectionchange')); });
    expect(add()).toBeNull();
    // Nor for a later revision, even with the words it was made on.
    for (const words of ['We look.', 'We look again.', 'We wait.', 'We stop.']) {
      await app.revise(source(words));
      act(() => { document.dispatchEvent(new Event('selectionchange')); });
      expect(add()).toBeNull();
    }
    select(text('Start'), 0, text('End'), 3);
    click(add()!);
    expect(app.entry().comment!.anchor).toMatchObject({ text: 'Start.\nWe stop.\nEnd' });
  });

  it('nor has one after a disconnect, until something is selected again', async () => {
    const source = (words: string) => ['Start.', words, 'End.'].join('\n\n');
    const app = await mount(source('We wait.'));
    select(text('Start'), 0, text('End'), 4);
    await app.revise(source('We stop.'));
    app.panel.update({ connected: false });
    app.panel.update({ connected: true });
    for (const again of [() => {}, () => document.dispatchEvent(new Event('selectionchange')), () => fireEvent.mouseUp(document.body), () => window.dispatchEvent(new Event('blur')),
      // A right click leaves the selection.
      () => { fireEvent.mouseDown(block('Start'), { button: 2 }); fireEvent.mouseUp(block('Start'), { button: 2 }); }]) {
      act(() => { again(); });
      await flush();
      expect([document.getSelection()!.isCollapsed, add()]).toEqual([false, null]);
    }
    await app.revise(source('We look.'));
    expect(add()).toBeNull();
    select(text('Start'), 0, text('End'), 3);
    click(add()!);
    expect(app.entry().comment!.anchor).toMatchObject({ text: 'Start.\nWe look.\nEnd' });
  });

  it('nor does a release bring it whose press came before the connection was back', async () => {
    const source = (words: string) => ['Start.', words, 'End.'].join('\n\n');
    const app = await mount(source('We wait.'));
    select(text('Start'), 0, text('End'), 4);
    await app.revise(source('We stop.'));
    // A right click leaves the selection.
    app.panel.update({ connected: false });
    fireEvent.mouseDown(block('Start'), { button: 2 });
    app.panel.update({ connected: true });
    fireEvent.mouseUp(block('Start'), { button: 2 });
    await flush();
    expect(add()).toBeNull();
  });

  it('but one has that a drag from before the connection was back still changed, on the words now shown', async () => {
    const source = (words: string) => ['Start.', words, 'End.'].join('\n\n');
    const app = await mount(source('We wait.'));
    select(text('Start'), 0, text('End'), 4);
    await app.revise(source('We stop.'));
    app.panel.update({ connected: false });
    fireEvent.mouseDown(block('Start'));
    select(text('Start'), 0, text('We stop'), 2);
    app.panel.update({ connected: true });
    expect(add()).toBeNull();
    select(text('Start'), 0, text('End'), 3);
    // Let go beside the document.
    fireEvent.mouseUp(document.querySelector('.combine-markdown')!.parentElement!);
    await flush();
    click(add()!);
    expect(app.entry().comment!.anchor).toMatchObject({ text: 'Start.\nWe stop.\nEnd' });
  });

  it('nor has one whose last block was replaced, which moves its end', async () => {
    const app = await mount('Start.\n\nThen.\n\nWe wait.\n\nMore.');
    select(text('Start'), 0, text('We wait'), 8);
    expect(add()).not.toBeNull();
    for (const words of ['We stop.', 'We look.']) {
      await app.revise(`Start.\n\nThen.\n\n${words}\n\nMore.`);
      act(() => { document.dispatchEvent(new Event('selectionchange')); });
      expect([document.getSelection()!.isCollapsed, add()]).toEqual([false, null]);
    }
    select(text('Start'), 0, text('Then'), 4);
    expect(add()).not.toBeNull();
  });
});

describe('23: the card', () => {
  const one = async () => {
    const app = await mount();
    await app.push([sent('1', 'waiting', await on(TEXT, 'Four'), agent('question', 'Which?')), sent('2', 'working', await on(TEXT, 'Seven'))]);
    return app;
  };

  it('opens from its mark with a click or the keyboard, one at a time, and Escape gives the focus back', async () => {
    await one();
    marks()[0]!.focus();
    click(marks()[0]!, 0);
    expect(marks().map((mark) => mark.getAttribute('aria-expanded'))).toEqual(['true', 'false']);
    expect(card()!.textContent).toContain('codex: Which?');
    // The next Tab after the mark is in the card.
    expect(marks()[0]!.nextElementSibling).toBe(card());
    const answer = within(card()!).getByRole('button', { name: 'Answer' });
    answer.focus();
    fireEvent.keyDown(answer, { key: 'Escape' });
    expect(card()).toBeNull();
    expect(document.activeElement).toBe(marks()[0]);
    click(marks()[0]!);
    click(marks()[1]!);
    expect(card()!.textContent).toContain('Comment 2');
    click(marks()[1]!);
    expect(card()).toBeNull();
  });

  it('stays open for a double click on its mark, and one on Answer leaves the box its focus', async () => {
    const app = await one();
    fireEvent.mouseDown(marks()[0]!, { detail: 1 });
    click(marks()[0]!);
    expect(fireEvent.mouseDown(marks()[0]!, { detail: 2 })).toBe(false);
    click(marks()[0]!, 2);
    expect([card() !== null, document.activeElement]).toEqual([true, marks()[0]]);
    fireEvent.mouseDown(card()!, { detail: 1 });
    click(within(card()!).getByRole('button', { name: 'Answer' }));
    expect([app.entry().open, card()]).toEqual([true, null]);
    expect(fireEvent.mouseDown(block('Seven'), { detail: 2 })).toBe(false);
  });

  it('is one card when its comments get marks of their own, and doesn’t come back once its mark has gone', async () => {
    const app = await mount();
    await app.push([sent('1', 'working', await on(TEXT, 'Four')), sent('2', 'working', await on(TEXT, 'six.'))]);
    click(marks()[0]!);
    expect(card()!.querySelectorAll('[data-comment]')).toHaveLength(2);
    await app.revise(TEXT.replace('Four five six.', 'Four five\n\nsix.'));
    expect(marks().map((mark) => mark.getAttribute('aria-expanded'))).toEqual(['true', 'false']);
    expect([...document.querySelectorAll('.panel-comments-card [data-comment]')].map((each) => (each as HTMLElement).dataset.comment)).toEqual(['1']);
    // Together again, both are in it.
    await app.revise(TEXT);
    expect(card()!.querySelectorAll('[data-comment]')).toHaveLength(2);
    await app.revise('# Other\n\nNothing of it.');
    expect(card()).toBeNull();
    await app.revise(TEXT);
    expect([marks().length, card()]).toEqual([1, null]);
  });

  it('takes no click after a comment came to share its mark', async () => {
    const app = await one();
    click(marks()[0]!);
    await app.push([sent('1', 'waiting', await on(TEXT, 'Four'), agent('question', 'Which?')), sent('3', 'working', await on(TEXT, 'five'))]);
    expect(card()!.querySelectorAll('[data-comment]')).toHaveLength(2);
    click(within(card()!).getAllByRole('button', { name: 'Drop request' })[0]!);
    expect(app.port.threadActions).toHaveLength(0);
  });

  it('takes a click at once after the change its own press made, and not after the next one', async () => {
    const app = await one();
    const clock = vi.spyOn(Date, 'now');
    clock.mockReturnValue(1_000_000);
    const at = await Promise.all(['Four', 'five', 'six.'].map((words) => on(TEXT, words)));
    const push = (ids: number[], first = 'Which?') => app.push(ids.map((id) => sent(String(id), 'waiting', at[id - 1]!, agent('question', id === 1 ? first : 'So?'))));
    const drop = () => click(within(card()!).getAllByRole('button', { name: 'Drop request' }).at(-1)!);
    const dropped = () => app.port.threadActions.map(({ action }) => ('id' in action ? action.id : null));
    const answered = async () => { await act(async () => { app.port.threadActions.at(-1)!.resolve(); }); };
    await push([1, 2, 3]);
    click(marks()[0]!);
    drop();
    await push([1, 2]);
    await answered();
    drop();
    expect(dropped()).toEqual(['3', '2']);
    // The press's own change, and within its two seconds an answer to the other comment.
    await push([1]);
    await answered();
    clock.mockReturnValue(1_000_300);
    await push([1], 'Which one of these?');
    drop();
    expect(dropped()).toEqual(['3', '2']);
    clock.mockReturnValue(1_001_000);
    drop();
    expect(dropped()).toEqual(['3', '2', '1']);
  });

  it('leaves Escape to an open dialog', async () => {
    await one();
    click(marks()[0]!);
    marks()[0]!.blur();
    const dialog = document.body.appendChild(document.createElement('div'));
    dialog.setAttribute('role', 'dialog');
    fireEvent.keyDown(document.body, { key: 'Escape' });
    expect(card()).not.toBeNull();
    dialog.remove();
    fireEvent.keyDown(document.body, { key: 'Escape' });
    expect(card()).toBeNull();
  });

  it('closes with a click elsewhere, which keeps its focus, and with Escape while the focus is nowhere', async () => {
    await one();
    click(marks()[0]!);
    fireEvent.mouseDown(card()!);
    expect(card()).not.toBeNull();
    fireEvent.mouseDown(block('One'));
    expect(card()).toBeNull();
    click(marks()[0]!);
    marks()[0]!.blur();
    fireEvent.keyDown(document.body, { key: 'Escape' });
    expect(card()).toBeNull();
    expect(document.activeElement).toBe(marks()[0]);
  });

  it('an answer changes only the mark while it is closed, and its words while it is open, with no focus or scroll moved', async () => {
    const app = await one();
    const field = document.createElement('textarea');
    document.body.append(field);
    field.focus();
    scrollTop = 40;
    const scrolls = vi.fn();
    app.panel.section().addEventListener('scroll', scrolls);
    const answered = async (words: string) => app.push([sent('1', 'done', await on(TEXT, 'Four'), agent('done', words)), sent('2', 'working', await on(TEXT, 'Seven'))]);
    await answered('Did it.');
    expect([states(), card(), document.activeElement, scrollTop]).toEqual([['done', 'open'], null, field, 40]);
    click(marks()[0]!);
    field.focus();
    cardHeight = 160;
    await answered('Did it, and more.');
    expect(card()!.textContent).toContain('codex: Did it, and more.');
    expect([document.activeElement, scrollTop]).toEqual([field, 40]);
    field.remove();
  });

  it('gives the focus to its mark when a push takes the button that has it, and to the tile when it all goes', async () => {
    const app = await one();
    const tile = document.createElement('div');
    tile.className = 'tile';
    const ask = document.createElement('button');
    ask.dataset.ask = '';
    app.panel.view.container.before(tile);
    tile.append(app.panel.view.container, ask);
    click(marks()[0]!);
    within(card()!).getByRole('button', { name: 'Answer' }).focus();
    await app.push([sent('1', 'done', await on(TEXT, 'Four'), agent('done', 'Did it.'))]);
    expect(document.activeElement).toBe(marks()[0]);
    within(card()!).getByRole('button', { name: 'Remove' }).focus();
    await app.push([]);
    expect(document.activeElement).toBe(ask);
    document.body.append(app.panel.view.container);
    tile.remove();
  });

  it('answers in the box, sends, drops and shows all, and takes no click after a push moved its buttons', async () => {
    const app = await one();
    click(marks()[0]!);
    cardHeight = 140;
    await app.push([sent('1', 'waiting', await on(TEXT, 'Four'), agent('question', 'Which one of these?')), sent('2', 'working', await on(TEXT, 'Seven'))]);
    click(within(card()!).getByRole('button', { name: 'Drop request' }));
    expect(app.port.threadActions).toHaveLength(0);
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 1_000);
    click(within(card()!).getByRole('button', { name: 'Drop request' }));
    expect(app.port.threadActions[0]!.action).toEqual({ type: 'close', id: '1' });
    expect(document.activeElement).toBe(marks()[0]);
    await act(async () => { app.port.threadActions[0]!.resolve(); });
    click(within(card()!).getByRole('button', { name: 'Answer' }));
    expect(app.entry()).toMatchObject({ open: true, replyTo: '1' });
    expect(card()).toBeNull();
  });

  it('a draft is edited, sent and deleted from it', async () => {
    const app = await mount();
    await app.push([], [draft('7', await on(TEXT, 'Four'))]);
    click(marks()[0]!);
    click(within(card()!).getByRole('button', { name: 'Send to codex' }));
    expect(app.port.threadActions[0]!.action).toEqual({
      type: 'send_drafts', drafts: [{ id: '7', place: { type: 'at', start: 5, end: 5, section: 0, blob: null } }], terminal: T8,
    });
    // Everything is off while that is out.
    expect(within(card()!).getByRole('button', { name: 'Delete' }).getAttribute('aria-disabled')).toBe('true');
    expect(add()).toBeNull();
    await act(async () => { app.port.threadActions[0]!.resolve(); });
    click(within(card()!).getByRole('button', { name: 'Edit' }));
    expect(app.entry().comment).toMatchObject({ id: '7' });
    expect(marks()[0]!.dataset.editing).toBe('');
    expect(tinted('combine-comment-picked')).toEqual(['Four']);
  });
});

describe('26: places', () => {
  const at = () => [Number.parseInt(card()!.style.top, 10), Number.parseInt(card()!.style.maxHeight, 10)];
  const bottom = () => at()[0]! + Math.min(cardHeight, at()[1]!);

  it('the card is where there is more room, inside the view, and scrolls when it is taller', async () => {
    const app = await mount();
    await app.push([sent('1', 'working', await on(TEXT, 'One')), sent('2', 'working', await on(TEXT, 'Filler 4.')), sent('3', 'working', await on(TEXT, 'Filler 15.'))]);
    click(marks()[0]!);
    expect(at()).toEqual([2 * LINE + 4, VIEW - 2 * LINE - 8]);
    // Line 8 of 10 in the view.
    click(marks()[1]!);
    expect(bottom()).toBe(8 * LINE - 4);
    cardHeight = 900;
    click(marks()[1]!);
    click(marks()[1]!);
    expect(at()).toEqual([4, 8 * LINE - 8]);
    // The last line of the document: the card ends inside it.
    cardHeight = 100;
    scrollTop = pageHeight() - VIEW;
    click(marks()[2]!);
    expect(bottom()).toBe(19 * LINE - 4);
  });

  it('a card in a one-line note covers it and ends inside the panel', async () => {
    const app = await mount('One.');
    cardHeight = 900;
    vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) {
      return this.matches('.view-panel') ? 60 : Math.min(cardHeight, 9_999);
    });
    await app.push([sent('1', 'working', await on('One.', 'One.'))]);
    click(marks()[0]!);
    expect(bottom()).toBeLessThanOrEqual(pageHeight());
    expect(at()[0]).toBeGreaterThanOrEqual(0);
  });

  it('marks follow their lines through a revision, a late picture and a resize, and an open card keeps its side while the page scrolls', async () => {
    const app = await mount();
    await app.push([sent('1', 'working', await on(TEXT, 'Seven'))]);
    click(marks()[0]!);
    const [top, room] = at();
    scrollTop = 60;
    fireEvent.scroll(app.panel.section());
    await app.push([sent('1', 'working', await on(TEXT, 'Seven'), agent('reply', 'Reading.'))]);
    expect(at()).toEqual([top, room]);
    await app.revise(`New.\n\n${TEXT}`);
    expect(tops()).toEqual([4]);
    expect(at()[0]).toBe(top! + LINE);
    // A picture above it loads, which only the size of the document says.
    const late = document.createElement('p');
    document.querySelector('.combine-markdown')!.prepend(late);
    act(() => resize.forEach((run) => run()));
    expect(tops()).toEqual([5]);
  });

  it('a place in the list scrolls there, and one in view scrolls nothing', async () => {
    const app = await mount();
    const [near, far] = [await on(TEXT, 'Four'), await on(TEXT, 'Filler 8.')];
    act(() => app.store.goTo(SPACE, 'p', near));
    expect(scrollTop).toBe(0);
    act(() => app.store.goTo(SPACE, 'p', far));
    expect(scrollTop).toBe(12 * LINE - (VIEW - LINE) / 2);
  });
});

describe('tinted passages', () => {
  it('are tinted once for a drawing, not again for each layout', async () => {
    const app = await mount();
    await app.push([sent('1', 'working', await on(TEXT, 'Four'))]);
    const before = marked.get('combine-comment');
    act(() => resize.forEach((run) => run()));
    click(marks()[0]!);
    expect(card()).not.toBeNull();
    expect(marked.get('combine-comment')).toBe(before);
    expect(tinted('combine-comment-picked')).toEqual(['Four']);
    fireEvent.keyDown(marks()[0]!, { key: 'Escape' });
    expect(tinted('combine-comment-picked')).toEqual([]);
  });

  it('of several panels are marked together, and go with their panel', async () => {
    const app = await mount();
    const elsewhere = {};
    const range = document.createRange();
    const other = document.createElement('p');
    other.textContent = 'Another panel.';
    range.selectNodeContents(other);
    act(() => tint('comment', elsewhere, [range]));
    await app.push([sent('1', 'working', await on(TEXT, 'Four'))]);
    expect(tinted()).toEqual(['Another panel.', 'Four']);
    expect(marked.get('combine-comment')!.priority).toBeLessThan(marked.get('combine-comment-picked')?.priority ?? -1);
    app.panel.view.unmount();
    expect(tinted()).toEqual(['Another panel.']);
    tint('comment', elsewhere, []);
    expect(marked.size).toBe(0);
  });

  it('without the highlight API leave the marks', async () => {
    vi.stubGlobal('Highlight', undefined);
    const app = await mount();
    await app.push([sent('1', 'working', await on(TEXT, 'Four'))]);
    expect(marks()).toHaveLength(1);
  });
});

it('a panel drawn anew in one commit keeps its places, as after its tile moved', async () => {
  const store = new ThreadStore(new MemoryPanelPort());
  const threads: ShellThreads = { store, space: () => offered };
  const anchor = await on(TEXT, 'Four');
  store.receive({
    kind: 'thread', hostId: HOST, nativeSession: '1' as DecimalU64, space: '/work', panel: 'p',
    thread: { agent: AGENT, hold: null, otherApp: null, requests: [], drafts: [draft('1', anchor)] },
  });
  const outcome = await renderSource('markdown', TEXT);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const drawing = new MarkdownDrawing(outcome.fragment.firstElementChild!, outcome.lines ?? [], null, '1');
  const Drawn = () => {
    usePassageComments(threads, HOST, '/work', 'p', true, drawing);
    return null;
  };
  const { rerender, unmount } = render(<Drawn key="left" />);
  expect(store.place(SPACE, 'p', anchor)).toMatchObject({ at: 'here' });
  rerender(<Drawn key="right" />);
  expect(store.place(SPACE, 'p', anchor)).toMatchObject({ at: 'here' });
  unmount();
  expect(store.place(SPACE, 'p', anchor)).toBeNull();
});

it('reads no text for a panel without comments', async () => {
  const read = vi.spyOn(MarkdownDrawing.prototype, 'text', 'get');
  const app = await mount();
  await app.push([{ ...sent('1', 'working', await on(TEXT, 'Four')), anchor: null }]);
  read.mockClear();
  await app.revise(`${TEXT}\n\nMore.`);
  expect(read).not.toHaveBeenCalled();
  expect(app.entry().shown).toBeNull();
});
