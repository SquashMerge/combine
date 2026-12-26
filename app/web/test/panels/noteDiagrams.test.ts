import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DiagramOutcome } from '../../src/model/render';
import { COVERED, FIGURE_EVENT } from '../../src/panels/figure';
import { NoteDiagrams, reasonOf } from '../../src/panels/noteDiagrams';
import { TextChanges } from '../../src/panels/textChanges';
import { attachRenderedLinks } from '../../src/panels/renderedLinks';
import { drawDiagram, renderSource } from '../../src/renderers/lazy';
import * as limits from '../../src/renderers/outcome';
import { stubCanvas } from '../support/canvas';
import shared from '../fixtures/note-diagram-limits.json';
import { cspViolations } from '../support/cspPolicy';
import { drawn } from '../support/textChanges';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';

const loaded = vi.hoisted(() => ({ mermaid: 0 }));
vi.mock('../../src/renderers/mermaid/render', async (original) => {
  loaded.mermaid += 1;
  return original();
});

beforeEach(() => stubCanvas());
afterEach(() => {
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

const fence = (source: string, language = 'mermaid') => `\`\`\`${language}\n${source}\n\`\`\``;
const flow = (label: string) => `flowchart TD\n  A[${label}] --> B`;
/** One whose drawing has an ID, for its title. */
const TITLED = `${flow('One')}\n  accTitle: One`;
/** A drawing of `size` characters, by its word. */
const fake = (size = 100) => vi.fn(async (source: string): Promise<DiagramOutcome> => {
  const fragment = document.createDocumentFragment();
  const drawing = document.createElement('div');
  drawing.className = 'combine-mermaid';
  drawing.innerHTML = `<svg width="200"><text>${source.split('\n')[0]}</text></svg>`;
  fragment.append(drawing);
  return { ok: true, fragment, size };
});

/** What the last document was shown by. */
let shownBy: NoteDiagrams | null = null;
/** Shows a document as the panel does, all of whose blocks are new. */
async function show(source: string, draw: (source: string) => Promise<DiagramOutcome> = drawDiagram) {
  const outcome = await renderSource('markdown', source, limits.MAX_FILE_BYTES);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const root = outcome.fragment.firstElementChild as Element;
  const inPlace = vi.fn((change: () => void) => change());
  const diagrams = new NoteDiagrams(draw, inPlace);
  shownBy = diagrams;
  await diagrams.prepare(root, outcome.lines ?? [], () => null, () => true);
  document.body.append(root);
  diagrams.lay(root, outcome.lines ?? []);
  const atOnce = said(root);
  await diagrams.rest();
  return { root, diagrams, atOnce, inPlace };
}
const pres = (root: Element) => [...root.querySelectorAll('pre')];
/** What each block has: `drawn`, the words in place of a drawing, or `null`. */
const said = (root: Element) => pres(root).map((pre) =>
  pre.hasAttribute(COVERED) ? 'drawn' : (pre.querySelector('.combine-figure-note')?.textContent ?? null));

describe('501, 7: which blocks are drawn', () => {
  it('loads the Mermaid renderer only for a document with such a block', async () => {
    expect(said((await show(`${fence('const a = 1;', 'ts')}\n\n    mermaid\n\n\`mermaid\``)).root)).toEqual([null, null]);
    expect(loaded.mermaid).toBe(0);
    expect(said((await show(fence(flow('One')))).root)).toEqual(['drawn']);
    expect(loaded.mermaid).toBe(1);
  });

  it.each([
    ['another case', fence(flow('One'), 'Mermaid')],
    ['words after the language', fence(flow('One'), 'mermaid title=x')],
    ['tildes', `~~~mermaid\n${flow('One')}\n~~~`],
    ['in an item', `- item\n\n  ${fence(flow('One')).replaceAll('\n', '\n  ')}`],
    ['in a quote', `> ${fence(flow('One')).replaceAll('\n', '\n> ')}`],
  ])('draws one with %s', async (_name, source) => {
    const { root } = await show(source);
    expect(said(root)).toEqual(['drawn']);
    expect(root.querySelector('svg')!.textContent).toContain('One');
    expect(root.querySelector('code')!.textContent).toBe(`${flow('One')}\n`);
  });

  it('leaves a language alone that only starts with it', async () => {
    const { root } = await show([fence(flow('One')), fence('classDiagram\n  mermaidjs', 'mermaidjs')].join('\n\n'));
    expect(said(root)).toEqual(['drawn', null]);
  });
});

it('501, 9: copies of a block are each drawn, and no ID is on the page twice', async () => {
  const one = fence(TITLED);
  const { root } = await show([one, 'x', one, `> ${one.replaceAll('\n', '\n> ')}`].join('\n\n'));
  expect(said(root)).toEqual(['drawn', 'drawn', 'drawn']);
  const ids = [...root.querySelectorAll('[id]')].map(({ id }) => id);
  expect(ids.length).toBeGreaterThan(2);
  expect(new Set(ids).size).toBe(ids.length);
});

describe('501, 11: time', () => {
  it('shows the document when it is up, and draws the rest in order, one in each task', async () => {
    let now = 0;
    vi.spyOn(performance, 'now').mockImplementation(() => now);
    const order: string[] = [];
    const real = fake();
    const draw = vi.fn(async (source: string) => {
      now += 60;
      order.push(source.trim());
      return real(source);
    });
    const ticks: number[] = [];
    const timers = vi.spyOn(globalThis, 'setTimeout').mockImplementation(((run: () => void, ms: number) => {
      if (ms > 0) return 0;
      ticks.push(order.length);
      queueMicrotask(run);
      return 0;
    }) as never);
    const { root, atOnce, inPlace } = await show(['a', 'b', 'c', 'd'].map((source) => fence(source)).join('\n\n'), draw);
    timers.mockRestore();
    expect(atOnce).toEqual(['drawn', 'drawn', null, null]);
    expect([said(root), order]).toEqual([['drawn', 'drawn', 'drawn', 'drawn'], ['a', 'b', 'c', 'd']]);
    expect(ticks).toEqual([2, 3]);
    // Once for what came between, and once for each late one.
    expect(inPlace).toHaveBeenCalledTimes(3);
  });

  it('isn’t waited for past it when the renderer is slow to load, and nothing is drawn twice', async () => {
    let release = () => {};
    const slow = new Promise<void>((done) => { release = done; });
    const real = fake();
    const draw = vi.fn(async (source: string) => { await slow; return real(source); });
    const showing = show([fence('a'), fence('b')].join('\n\n'), draw);
    await vi.waitFor(() => expect(said(document.body)).toEqual([null, null]));
    const told = vi.fn();
    document.body.addEventListener(FIGURE_EVENT, told);
    release();
    const { root } = await showing;
    document.body.removeEventListener(FIGURE_EVENT, told);
    expect(told).toHaveBeenCalledTimes(2);
    expect(said(root)).toEqual(['drawn', 'drawn']);
    expect(draw).toHaveBeenCalledTimes(2);
  });
});

it('501, 12: a newer document that is never shown only holds up the drawing of the older one', async () => {
  let now = 0;
  vi.spyOn(performance, 'now').mockImplementation(() => now);
  const asked: { source: string; go: () => void }[] = [];
  const real = fake();
  const draw = (source: string) => new Promise<DiagramOutcome>((done) => { asked.push({ source: source.trim(), go: () => done(real(source)) }); });
  const older = show(['a', 'b', 'c'].map((source) => fence(source)).join('\n\n'), draw);
  const go = (n: number) => vi.waitFor(() => asked[n]!.go());
  await vi.waitFor(() => expect(asked).toHaveLength(1));
  now = 150;
  await go(0);
  await vi.waitFor(() => expect(asked).toHaveLength(2));
  const outcome = await renderSource('markdown', fence('x'));
  if (!outcome.ok) throw new Error(outcome.error.message);
  const newer = shownBy!.prepare(outcome.fragment.firstElementChild!, outcome.lines ?? [], () => null, () => true);
  await go(1);
  await new Promise((done) => { setTimeout(done, 30); });
  expect(asked.map(({ source }) => source)).toEqual(['a', 'b', 'x']);
  await go(2);
  await newer;
  await go(3);
  expect(said((await older).root)).toEqual(['drawn', 'drawn', 'drawn']);
  expect(asked).toHaveLength(4);
});

describe('501, 13: a block that can’t be drawn', () => {
  it('stays code and says the document’s line and Pele’s reason', async () => {
    const { root } = await show(['# Title', 'Some words', fence('flowchart TD\n  A -->'), `- item\n\n  ${fence('pie\n  "a" : -1').replaceAll('\n', '\n  ')}`].join('\n\n'));
    expect(said(root)).toEqual([
      'Couldn\'t draw this diagram, line 7: Expecting \'NODE_STRING\', got \'EOF\'',
      'Couldn\'t draw this diagram: "a" has invalid value: -1. Negative values are not allowed in pie charts. All slice values must be >= 0.',
    ]);
  });

  it.each(shared.messages)('501, 23: says as the daemon does: $name', ({ message, shown }) => {
    expect(reasonOf(message)).toBe(shown);
  });
});

describe('501, 14: limits', () => {
  const chain = (edges: number) => `flowchart TD\n${Array.from({ length: edges }, (_, i) => `n${i % 9}-->n${(i + 1) % 9}`).join('\n')}`;

  it('a block’s source', async () => {
    const pad = (bytes: number) => fence(`${'é'.repeat(4)}${'x'.repeat(bytes - 9)}`);
    const { root } = await show([pad(20_000), pad(20_001)].join('\n\n'), fake());
    expect(said(root)).toEqual(['drawn', shared.notDrawn.sourceBytes]);
  });

  it('a block’s edges, with Pele', async () => {
    const { root } = await show([chain(500), chain(501)].map((source) => fence(source)).join('\n\n'));
    expect(said(root)).toEqual(['drawn', 'Not drawn: it has more than 500 edges']);
  }, 30_000);

  it('a block’s drawing, with Pele', async () => {
    // Nodes only: 2,000 of them are small in source.
    const { root } = await show(fence(`flowchart TD\n${Array.from({ length: 2_000 }, (_, i) => `n${i}`).join(';')}`));
    expect(said(root)).toEqual(['Not drawn: its drawing has more than 500,000 characters']);
  }, 30_000);

  it('how many, all their source and all their drawings', async () => {
    const many = await show(Array.from({ length: 51 }, () => fence('a')).join('\n\n'), fake());
    expect(said(many.root).slice(48)).toEqual(['drawn', 'drawn', shared.notDrawn.diagrams]);

    const block = fence('x'.repeat(19_999));
    const long = await show([...Array.from({ length: 5 }, () => block), '```mermaid\n```'].join('\n\n'), fake());
    expect(said(long.root)).toEqual(Array(6).fill('drawn'));
    const longer = await show([...Array.from({ length: 5 }, () => block), fence('a')].join('\n\n'), fake());
    expect(said(longer.root).at(-1)).toBe(shared.notDrawn.documentSourceBytes);

    const eight = Array.from({ length: 8 }, () => fence('a'));
    expect(said((await show(eight.join('\n\n'), fake(500_000))).root)).toEqual(Array(8).fill('drawn'));
    const nine = await show([...eight, fence('b')].join('\n\n'), fake(500_000));
    expect(said(nine.root)[8]).toBe(shared.notDrawn.documentSvgCharacters);
  });

  it('501, 23: are the daemon’s', () => {
    expect(shared.limits).toEqual({
      sourceBytes: limits.MAX_BLOCK_BYTES,
      edges: limits.MAX_BLOCK_EDGES,
      svgCharacters: limits.MAX_BLOCK_SVG_CHARACTERS,
      diagrams: limits.MAX_NOTE_DIAGRAMS,
      documentSourceBytes: limits.MAX_NOTE_SOURCE_BYTES,
      documentSvgCharacters: limits.MAX_NOTE_SVG_CHARACTERS,
    });
  });

  it('501, 23: count as the daemon does', async () => {
    const [large, almost] = [fence('x'.repeat(20_000)), fence('x'.repeat(19_999))];
    // One too large is one of the 50, and its source isn't in the document's.
    const many = await show([large, ...Array.from({ length: 50 }, () => fence('a'))].join('\n\n'), fake());
    expect(said(many.root)).toEqual([shared.notDrawn.sourceBytes, ...Array(49).fill('drawn'), shared.notDrawn.diagrams]);
    const five = await show([almost, large, almost, almost, almost, almost].join('\n\n'), fake());
    expect(said(five.root)).toEqual(['drawn', shared.notDrawn.sourceBytes, ...Array(4).fill('drawn')]);
    // The first past a limit of the document ends the drawing, for small ones and for one too large.
    const draw = fake();
    const ended = await show([...Array.from({ length: 6 }, () => almost), large, fence('a')].join('\n\n'), draw);
    expect(said(ended.root)).toEqual([...Array(5).fill('drawn'), ...Array(3).fill(shared.notDrawn.documentSourceBytes)]);
    expect(draw).toHaveBeenCalledTimes(5);
  });

  it('stops drawing at the first past the drawings’ limit', async () => {
    const draw = fake(500_000);
    await show(Array.from({ length: 12 }, () => fence('a')).join('\n\n'), draw);
    expect(draw).toHaveBeenCalledTimes(9);
  });
});

it('501, 16: a block’s drawing has nothing that runs, loads or leaves, and an https link opens once', async () => {
  const source = `flowchart TD
  A["<script>window.bad = 1</script><img src=x onerror=alert(1)>"] --> B
  C@{ img: "https://example.com/x.png", label: "Remote" }
  click B href "javascript:alert(1)"
  D --> E[Docs]
  click E href "https://example.com/docs"`;
  const { root } = await show(fence(source));
  expect(said(root)).toEqual(['drawn']);
  const svg = root.querySelector('svg')!;
  expect(svg.querySelector('script, iframe, foreignObject')).toBeNull();
  expect(svg.outerHTML).not.toMatch(/javascript:|onerror="|href="https:\/\/example.com\/x.png/);
  const drawing = document.createDocumentFragment();
  drawing.append(root.querySelector('.combine-mermaid')!.cloneNode(true));
  expect(cspViolations(drawing)).toEqual([]);

  const port = new MemoryOpenUrlPort();
  const detach = attachRenderedLinks(root as HTMLElement, port);
  const links = [...svg.querySelectorAll('[data-combine-open-url]')];
  expect(links).toHaveLength(1);
  links[0]!.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
  detach();
  expect(port.urls).toEqual(['https://example.com/docs']);
});

describe('501, 17 and 18: the drawing and its button', () => {
  it('gets no smaller than 60% of its size', async () => {
    const { root } = await show(fence('a'), fake());
    expect(root.querySelector('svg')!.style.minWidth).toBe('120px');
  });

  it('shows the source and the drawing again, and says so', async () => {
    const { root, inPlace } = await show([fence('a'), fence('b')].join('\n\n'), fake());
    const told: EventTarget[] = [];
    root.addEventListener(FIGURE_EVENT, ({ target }) => told.push(target!));
    const button = pres(root)[1]!.querySelector('button')!;
    const state = () => [said(root)[1], button.textContent, button.getAttribute('aria-label')];
    expect(state()).toEqual(['drawn', 'Source', 'Show source, diagram 2']);
    // It stays where it is when the drawing goes.
    expect(button.previousSibling).toBeNull();
    const calls = inPlace.mock.calls.length;
    button.click();
    expect(state()).toEqual([null, 'Diagram', 'Show diagram 2']);
    button.click();
    expect(state()).toEqual(['drawn', 'Source', 'Show source, diagram 2']);
    expect(told).toEqual([pres(root)[1], pres(root)[1]]);
    expect(inPlace.mock.calls.length - calls).toBe(2);
  });
});

it('380, 16: what a diagram said before is neither drawn nor counted, on its own or in a list', async () => {
  const inList = (source: string) => `- item\n\n  ${fence(source).replaceAll('\n', '\n  ')}`;
  const old = await drawn([inList(flow('Zero')), fence(flow('Gone')), inList(`${flow('Old')}\n  B --> C`)].join('\n\n'));
  const source = inList(`${flow('One')}\n  B --> C`);
  const now = await drawn(source);
  const changes = new TextChanges();
  changes.against(old.root);
  document.body.append(now.root);
  changes.lay(now.root, now.keys);
  const old2 = '- item\n\n  ```\n  x\n  ```\n\n';
  expect(now.root.querySelectorAll('.combine-removed pre, pre.combine-removed').length, old2).toBe(2);
  const draw = fake();
  const diagrams = new NoteDiagrams(draw, (change) => change());
  await diagrams.prepare(now.root, now.lines, () => null, () => true);
  diagrams.lay(now.root, now.lines);
  await diagrams.rest();
  expect(draw.mock.calls).toEqual([[`${flow('One')}\n  B --> C\n`]]);
  expect(now.root.querySelectorAll('.combine-figure')).toHaveLength(1);
  // The next document's block is the one on screen, though another stands before it there.
  now.root.querySelector('ul:not(.combine-removed) > li')!.insertAdjacentHTML('afterbegin', '<pre class="combine-removed"><code>x</code></pre>');
  const next = await drawn(source);
  await diagrams.prepare(next.root, next.lines, () => now.root.querySelector(':scope > ul:not(.combine-removed)'), () => true);
  expect(draw).toHaveBeenCalledTimes(1);
});
