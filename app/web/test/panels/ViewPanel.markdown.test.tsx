import { act, cleanup } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { keepMarkdownPlaces } from '../../src/panels/markdownReader';
import { renderSource } from '../../src/renderers/lazy';
import type { DecimalU64 } from '../../src/model/ids';
import type { ThreadSpace } from '../../src/model/panelThreads';
import type { DiagramOutcome } from '../../src/model/render';
import { ThreadStore } from '../../src/shell/usePanelThreads';
import { stubCanvas } from '../support/canvas';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { content, flush, HOST, listed, mountPanel } from '../support/viewPanel';

/** Draws a Mermaid block in place of the real renderer, once it is set. */
const mermaid = vi.hoisted(() => ({ draw: null as null | ((source: string) => Promise<unknown>), calls: [] as string[] }));
vi.mock('../../src/renderers/mermaid/render', async (original) => {
  const real = await original<typeof import('../../src/renderers/mermaid/render')>();
  return {
    ...real,
    renderBlock: (source: string) => {
      mermaid.calls.push(source);
      return mermaid.draw?.(source) ?? real.renderBlock(source);
    },
  };
});

const LINE = 20;
const VIEW = 100;
let scrollTop = 0;

/** Every block is one line high, below a 28 px line for each status or failure. */
beforeEach(() => {
  scrollTop = 0;
  stubCanvas();
  mermaid.draw = null;
  mermaid.calls = [];
  const all = () => [...document.querySelectorAll('.combine-markdown > *')];
  const above = () => document.querySelectorAll('.view-panel > :not(.view-panel-page)').length * 28;
  // The margin below the document, for the comments' marks.
  const below = () => document.querySelectorAll('.view-panel-page[data-comments]').length * 24;
  const clamp = (value: number) => Math.max(0, Math.min(value, above() + all().length * LINE + below() - VIEW));
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) {
    return this.isConnected ? VIEW : 0;
  });
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(() => above() + all().length * LINE + below());
  vi.spyOn(Element.prototype, 'scrollTop', 'get').mockImplementation(() => (scrollTop = clamp(scrollTop)));
  vi.spyOn(Element.prototype, 'scrollTop', 'set').mockImplementation((value) => void (scrollTop = clamp(value)));
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const block = Math.max(all().indexOf(this), 0);
    const top = this.matches('.view-panel') ? 0 : above() + block * LINE - scrollTop;
    return { top, bottom: top + LINE, height: LINE } as DOMRect;
  });
});

afterEach(() => {
  cleanup();
  keepMarkdownPlaces(HOST, '/work', new Set());
  vi.restoreAllMocks();
});

const doc = (...added: string[]) => [...added, ...Array.from({ length: 20 }, (_, i) => `line ${i + 1}`)].join('\n\n');
const at = (text: string) =>
  [...document.querySelectorAll('.combine-markdown > *')].find((p) => p.textContent === text)?.getBoundingClientRect().top;

const SPACE: ThreadSpace = { terminals: [], agents: [], session: { connectionNumber: '1' as DecimalU64, instance: 'c' }, instance: 'c', lastAgent: null };

function mount(source: Record<string, string>) {
  const port = new MemoryPanelPort();
  let revision = '1';
  port.autoAnswer(() => content(revision, source[revision]));
  const panel = mountPanel({ port, entry: listed('1'), render: renderSource, threads: { store: new ThreadStore(port), space: () => SPACE } });
  return {
    ...panel,
    /** Lists a revision, and doesn't wait for it. */
    go(next: string) {
      revision = next;
      panel.update({ entry: listed(next) });
    },
    async show(next: string) {
      this.go(next);
      await vi.waitFor(async () => {
        await flush();
        expect(panel.section().getAttribute('data-shown-revision')).toBe(next);
      }, 10_000);
    },
  };
}

it('keeps the block being read through a revision, a failure line and a remount, and says nothing', async () => {
  const panel = mount({ 1: doc(), 2: doc('new', 'newer'), 4: doc('new') });
  await panel.show('1');
  scrollTop = 5 * LINE + 7;
  panel.section().dispatchEvent(new Event('scroll'));
  expect(at('line 6')).toBe(-7);

  await panel.show('2');
  expect(at('line 6')).toBe(-7);
  expect([...panel.content().querySelectorAll('.combine-changed')].map((p) => p.textContent)).toEqual(['new', 'newer']);
  expect(panel.section().querySelector('[role="status"], [role="alert"], [aria-live]')).toBeNull();

  panel.update({ entry: listed('3', 'failed', { code: 'too_large', message: 'too large', line: null, column: null, snippet: null }) });
  expect(panel.section().querySelector('[role="alert"]')).not.toBeNull();
  expect(at('line 6')).toBe(-7);

  await panel.show('4');
  expect(at('line 6')).toBe(-7);

  // The event of the last scroll hasn't come when the tab is switched.
  scrollTop = 9 * LINE;
  act(() => panel.view.unmount());
  const again = mount({ 1: doc('while', 'it', 'was', 'hidden') });
  await again.show('1');
  expect(at('line 9')).toBe(0);
  expect(again.content().querySelector('.combine-changed')).toBeNull();
});

it('keeps a scroll whose event has not come when it is drawn again with the same props', async () => {
  const panel = mount({ 1: doc() });
  await panel.show('1');
  scrollTop = 3 * LINE;
  panel.section().dispatchEvent(new Event('scroll'));
  scrollTop = 9 * LINE;
  panel.update({});
  expect(at('line 10')).toBe(0);
  panel.update({});
  expect(at('line 10')).toBe(0);
});

const chart = (label: string) => `\`\`\`mermaid\nflowchart TD\n  accTitle: ${label}\n  A[${label}] --> B\n\`\`\``;
/** Drawing goes on after the document is shown, where the machine is slow. */
const all = (labels: string[]) => vi.waitFor(() => expect(drawn()).toEqual(labels.map((label) => expect.stringContaining(label))), 10_000);
const pres = () => [...document.querySelectorAll('pre')];
const drawn = () => pres().map((pre) => (pre.hasAttribute('data-drawn')
  ? pre.querySelector('svg')!.textContent!.trim() : (pre.querySelector('.combine-figure-note')?.textContent ?? null)));
const ids = () => [...document.querySelectorAll('.combine-markdown [id]')].map(({ id }) => id);

it('501, 8: only the edited diagram is drawn again, and nothing else is new', async () => {
  const text = (label: string) => [doc(), chart('One'), 'between', chart(label), '- item\n- other'].join('\n\n');
  const panel = mount({ 1: text('Two'), 2: text('Three') });
  await panel.show('1');
  await all(['One', 'Two']);
  const before = [...document.querySelectorAll('.combine-markdown > *')];
  const svg = pres()[0]!.querySelector('svg');
  mermaid.calls = [];
  await panel.show('2');
  const after = [...document.querySelectorAll('.combine-markdown > *')];
  expect(after.map((node, i) => node === before[i])).toEqual(before.map((node) => node !== before[22]));
  expect(pres()[0]!.querySelector('svg')).toBe(svg);
  expect([...document.querySelectorAll('.combine-changed')]).toEqual([pres()[1]]);
  await all(['One', 'Three']);
  expect(mermaid.calls).toHaveLength(1);
});

it('501, 9: one that moved, was doubled or is in a changing list is drawn, with its own IDs', async () => {
  const inList = (item: string) => `- ${item}\n\n  ${chart('List').replaceAll('\n', '\n  ')}`;
  const panel = mount({
    1: ['a', chart('One'), 'b', chart('Two'), inList('x')].join('\n\n'),
    2: ['a', chart('Two'), 'b', chart('One'), chart('One'), inList('y')].join('\n\n'),
  });
  await panel.show('1');
  await panel.show('2');
  await all(['Two', 'One', 'One', 'List']);
  expect(ids().length).toBeGreaterThan(3);
  expect(new Set(ids()).size).toBe(ids().length);
});

it('501, 13: broken, fixed and broken again, and the revision counts as shown', async () => {
  const broken = `# Title\n\n\`\`\`mermaid\nflowchart TD\n  A -->\n\`\`\``;
  const said = 'Couldn\'t draw this diagram, line 5: Expecting \'NODE_STRING\', got \'EOF\'';
  const panel = mount({ 1: broken, 2: `# Title\n\n${chart('One')}`, 3: broken });
  await panel.show('1');
  expect(drawn()).toEqual([said]);
  expect(panel.port.reports.at(-1)).toMatchObject({ report: { status: 'rendered', error: null } });
  await panel.show('2');
  expect(drawn()).toEqual([expect.stringContaining('One')]);
  await panel.show('3');
  expect(drawn()).toEqual([said]);
  expect(panel.section().querySelector('[role="alert"]')).toBeNull();
});

it('501, 13: a block that stays has its line and its number anew when text comes above it', async () => {
  const broken = '```mermaid\nflowchart TD\n  A -->\n```';
  const panel = mount({ 1: [broken, chart('One')].join('\n\n'), 2: ['new', chart('Zero'), broken, chart('One')].join('\n\n') });
  await panel.show('1');
  expect([drawn()[0], pres()[1]!.querySelector('button')!.ariaLabel ?? pres()[1]!.querySelector('button')!.getAttribute('aria-label')])
    .toEqual([expect.stringContaining('line 3:'), 'Show source, diagram 2']);
  const stays = pres()[0];
  await panel.show('2');
  expect(pres()[1]).toBe(stays);
  await vi.waitFor(() => expect(pres()[0]!.hasAttribute('data-drawn')).toBe(true));
  expect([drawn()[1], pres()[2]!.querySelector('button')!.getAttribute('aria-label')])
    .toEqual([expect.stringContaining('line 11:'), 'Show source, diagram 3']);
});

/** A renderer of blocks whose drawings the test releases. */
function held() {
  const waiting: { source: string; release: () => void }[] = [];
  mermaid.draw = (source) => new Promise<DiagramOutcome>((resolve) => {
    waiting.push({ source, release: () => {
      const fragment = document.createDocumentFragment();
      const drawing = document.createElement('div');
      drawing.innerHTML = `<svg width="10"><text>${/\[(.*)\]/.exec(source)![1]}</text></svg>`;
      fragment.append(drawing);
      resolve({ ok: true, fragment, size: 10 });
    } });
  });
  return waiting;
}

/** The document waits for its first drawing, however long the test takes. */
function noTimer(): void {
  const real = globalThis.setTimeout;
  vi.spyOn(globalThis, 'setTimeout').mockImplementation(((run: () => void, ms?: number) => real(run, ms === 100 ? 1e6 : ms)) as never);
}
const labels = (waiting: { source: string }[]) => waiting.map(({ source }) => /\[(.*)\]/.exec(source)![1]);
const count = async (waiting: unknown[], length: number) => vi.waitFor(async () => { await flush(); expect(waiting).toHaveLength(length); }, 10_000);
const pause = () => act(async () => { await new Promise((done) => { setTimeout(done, 30); }); });

it('501, 12: the drawing for an older revision waits while a newer one is prepared, and a block of both is drawn once', async () => {
  const waiting = held();
  noTimer();
  let now = 0;
  vi.spyOn(performance, 'now').mockImplementation(() => now);
  const panel = mount({ 1: ['One', 'Two', 'Three'].map(chart).join('\n\n'), 2: ['Two', 'Four'].map(chart).join('\n\n') });
  await count(waiting, 1);
  now = 150;
  await act(async () => waiting[0]!.release());
  await count(waiting, 2);
  act(() => panel.go('2'));
  await pause();
  expect(labels(waiting)).toEqual(['One', 'Two']);
  await act(async () => waiting[1]!.release());
  await pause();
  expect(labels(waiting)).toEqual(['One', 'Two', 'Four']);
  await act(async () => waiting[2]!.release());
  await all(['Two', 'Four']);
  await pause();
  expect(waiting).toHaveLength(3);
});

describe('501, 14: a block that stays, and the limits', () => {
  const many = Array.from({ length: 50 }, (_, i) => chart(`Many ${i}`));
  const refused = 'Not drawn: this document has more than 50 diagrams';
  const quick = (size = 10) => async (source: string): Promise<DiagramOutcome> => {
    const fragment = document.createDocumentFragment();
    const drawing = document.createElement('div');
    drawing.innerHTML = `<svg width="10"><text>${/\[(.*)\]/.exec(source)![1]}</text></svg>`;
    fragment.append(drawing);
    return { ok: true, fragment, size };
  };

  it('one that was past a limit is drawn before the revision that has it within is shown', async () => {
    mermaid.draw = quick();
    const inQuote = `> ${chart('Quoted').replaceAll('\n', '\n> ')}`;
    const panel = mount({ 1: [...many, chart('Last'), inQuote].join('\n\n'), 2: [chart('Last'), inQuote].join('\n\n') });
    await panel.show('1');
    await vi.waitFor(() => expect(drawn().slice(49)).toEqual(['Many 49', refused, refused]), 10_000);
    const last = pres()[50];
    const waiting = held();
    noTimer();
    vi.spyOn(performance, 'now').mockReturnValue(0);
    act(() => panel.go('2'));
    await count(waiting, 1);
    expect(pres()).toHaveLength(52);
    await act(async () => waiting[0]!.release());
    await count(waiting, 2);
    expect([labels(waiting), pres()[50]!.querySelector('svg')]).toEqual([['Last', 'Quoted'], null]);
    await act(async () => waiting[1]!.release());
    await all(['Last', 'Quoted']);
    expect(pres()[0]).toBe(last);
    expect(waiting).toHaveLength(2);
  });

  it('and doesn’t say so any more where it has to wait', async () => {
    mermaid.draw = quick();
    const panel = mount({ 1: [...many, chart('Last')].join('\n\n'), 2: [chart('New'), chart('Last')].join('\n\n') });
    await panel.show('1');
    await vi.waitFor(() => expect(drawn()[50]).toBe(refused), 10_000);
    const waiting = held();
    noTimer();
    let now = 0;
    vi.spyOn(performance, 'now').mockImplementation(() => now);
    act(() => panel.go('2'));
    await count(waiting, 1);
    now = 150;
    await act(async () => waiting[0]!.release());
    await count(waiting, 2);
    expect([drawn(), pres()[1]!.querySelector('.combine-figure')]).toEqual([['New', null], null]);
    await act(async () => waiting[1]!.release());
    await all(['New', 'Last']);
  });

  it('its drawing counts before the document is shown too', async () => {
    mermaid.draw = quick(500_000);
    const eight = many.slice(0, 8);
    const panel = mount({ 1: eight.join('\n\n'), 2: [...eight, chart('A'), chart('B'), chart('C')].join('\n\n') });
    await panel.show('1');
    await all(eight.map((_, i) => `Many ${i}`));
    mermaid.calls = [];
    await panel.show('2');
    await vi.waitFor(() => expect(drawn().slice(8)).toEqual(Array(3).fill(expect.stringContaining('4,000,000 characters'))), 10_000);
    expect(mermaid.calls).toHaveLength(1);
  });
});

it('501, 12: a newer revision stops the drawing for an older one, which is never shown', async () => {
  const waiting = held();
  noTimer();
  vi.spyOn(performance, 'now').mockReturnValue(0);
  const panel = mount({ 1: [chart('One'), chart('Two')].join('\n\n'), 2: chart('Three') });
  await flush();
  await vi.waitFor(async () => { await flush(); expect(waiting).toHaveLength(1); });
  act(() => panel.go('2'));
  await vi.waitFor(async () => { await flush(); expect(waiting).toHaveLength(2); });
  await act(async () => waiting[0]!.release());
  await flush();
  // `Two` is never asked for, and `One` isn't shown.
  expect([waiting.map(({ source }) => /\[(.*)\]/.exec(source)![1]), drawn()]).toEqual([['One', 'Three'], []]);
  await act(async () => waiting[1]!.release());
  await all(['Three']);
});

it('501, 12: what is left for later stops with a newer revision and with the panel', async () => {
  const waiting = held();
  const clock = vi.spyOn(performance, 'now');
  let now = 0;
  clock.mockImplementation(() => now);
  const panel = mount({ 1: [chart('One'), chart('Two'), chart('Three')].join('\n\n'), 2: 'none' });
  await vi.waitFor(async () => { await flush(); expect(waiting).toHaveLength(1); });
  now = 150;
  await act(async () => waiting[0]!.release());
  await vi.waitFor(async () => { await flush(); expect(waiting).toHaveLength(2); });
  // The time is up: it is shown with one drawing, and the next is on its way.
  expect(drawn()).toEqual(['One', null, null]);
  await panel.show('2');
  await act(async () => waiting[1]!.release());
  await act(async () => { await new Promise((done) => { setTimeout(done, 20); }); });
  expect([waiting.length, pres()]).toEqual([2, []]);

  const other = mount({ 1: [chart('Four'), chart('Five')].join('\n\n') });
  await vi.waitFor(async () => { await flush(); expect(waiting).toHaveLength(3); });
  act(() => other.view.unmount());
  await act(async () => waiting[2]!.release());
  await act(async () => { await new Promise((done) => { setTimeout(done, 20); }); });
  expect(waiting).toHaveLength(3);

  // Closed while the late ones are drawn.
  mount({ 1: [chart('Six'), chart('Seven'), chart('Eight')].join('\n\n') });
  await vi.waitFor(async () => { await flush(); expect(waiting).toHaveLength(4); });
  now = 300;
  await act(async () => waiting[3]!.release());
  await vi.waitFor(async () => { await flush(); expect(waiting).toHaveLength(5); });
  act(() => cleanup());
  await act(async () => waiting[4]!.release());
  await act(async () => { await new Promise((done) => { setTimeout(done, 20); }); });
  expect(waiting).toHaveLength(5);
});

it('501, 15: without the Mermaid renderer the document is shown, with a line above each block', async () => {
  mermaid.draw = async () => ({ ok: false, error: { message: 'The mermaid renderer is not available.' } });
  const panel = mount({ 1: ['a', chart('One'), chart('Two')].join('\n\n') });
  await panel.show('1');
  expect(drawn()).toEqual(Array(2).fill('Couldn\'t draw this diagram: The mermaid renderer is not available.'));
  expect(panel.port.reports.at(-1)).toMatchObject({ report: { status: 'rendered' } });
});

it('501, 18: a tab that comes back has its place, and its code hidden again', async () => {
  const source = [doc(), chart('One')].join('\n\n');
  const panel = mount({ 1: source });
  await panel.show('1');
  act(() => pres()[0]!.querySelector('button')!.click());
  expect(drawn()).toEqual([null]);
  scrollTop = 5 * LINE;
  act(() => panel.view.unmount());
  const again = mount({ 1: source });
  await again.show('1');
  expect([drawn(), at('line 6')]).toEqual([[expect.stringContaining('One')], 0]);
});

it.each([
  ['without a Mermaid block', doc()],
  ['with one', [chart('One'), doc()].join('\n\n')],
  ['with one at the end', [doc(), chart('One')].join('\n\n')],
])('501, 18: a panel left at its end, or just above it, comes back there, %s', async (_name, source) => {
  for (const above of [0, 7, 15, 40]) {
    const panel = mount({ 1: source });
    await panel.show('1');
    await vi.waitFor(() => expect(pres().every((pre) => pre.hasAttribute('data-drawn'))).toBe(true), 10_000);
    const end = document.querySelectorAll('.combine-markdown > *').length * LINE + 24 - VIEW - above;
    scrollTop = end;
    panel.section().dispatchEvent(new Event('scroll'));
    act(() => panel.view.unmount());
    const again = mount({ 1: source });
    await again.show('1');
    await pause();
    expect([above, document.querySelector('.view-panel')!.scrollTop]).toEqual([above, end]);
    act(() => again.view.unmount());
  }
});
