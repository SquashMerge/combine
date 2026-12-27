import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { CHANGED_CLASS, CHANGED_MS, keepMarkdownPlaces, MarkdownReader } from '../../src/panels/markdownReader';
import { renderMarkdown } from '../../src/renderers/markdown/render';
import { TextChanges } from '../../src/panels/textChanges';
import { putFigure } from '../support/figure';
import { drawn } from '../support/textChanges';

const HOST = 'host-1' as HostId;
const LINE = 20;
const VIEW = 100;

/**
 * jsdom has no layout, so this gives the document one: each block is 20 px high, or 20 times the
 * `×<n>` in its text, one under the other. test/manual/markdown-scroll.html checks the real thing.
 */
const LEAVES = 'h1, h2, p, pre, tr, li';
const ownText = (el: Element) => [...el.childNodes].filter((n) => !/^[UO]L$/.test(n.nodeName)).map((n) => n.textContent).join('');
const ownHeight = (el: Element) => Number(/×(\d+)/.exec(ownText(el))?.[1] ?? 1) * LINE;

let scroller: HTMLElement;
let host: HTMLElement;
/** The height of a status line above the document. */
let above = 0;
/** The margin below the document. */
let below = 0;
let height = VIEW;
let scrollTop = 0;
/** How far a trackpad's bounce holds the view past its end, or below 0 its start. */
let bounce = 0;

const leaves = () => [...host.querySelectorAll(LEAVES)].filter((el) => el.parentElement?.closest('li') === null || el.nodeName === 'LI');
const total = () => above + leaves().reduce((sum, el) => sum + ownHeight(el), 0) + below;
const clamp = (value: number) => Math.max(0, Math.min(value, total() - height));
function topOf(el: Element): number {
  let y = above;
  for (const leaf of leaves()) {
    if (leaf === el) return y;
    y += ownHeight(leaf);
  }
  throw new Error(`no such block: ${el.outerHTML}`);
}

const readers: MarkdownReader[] = [];

function mount(panel = 'p'): MarkdownReader {
  for (const old of readers.splice(0)) old.dispose();
  document.body.innerHTML = '<section><div></div></section>';
  scroller = document.querySelector('section') as HTMLElement;
  host = document.querySelector('div') as HTMLElement;
  scrollTop = 0;
  Object.defineProperty(scroller, 'clientHeight', { get: () => height });
  Object.defineProperty(scroller, 'scrollHeight', { get: () => Math.max(total(), height) });
  Object.defineProperty(scroller, 'scrollTop', {
    get: () => (scrollTop = clamp(scrollTop)) + bounce,
    set: (value: number) => (scrollTop = clamp(value)),
  });
  const reader = new MarkdownReader(scroller, host, HOST, '/work', panel);
  readers.push(reader);
  return reader;
}

async function draw(reader: MarkdownReader, source: string | string[], path?: string): Promise<void> {
  const outcome = await renderMarkdown(typeof source === 'string' ? source : source.join('\n\n'));
  if (!outcome.ok) throw new Error(outcome.error.message);
  reader.draw(outcome.fragment, path);
}

const scroll = (to: number, event = true) => {
  scroller.scrollTop = to;
  if (event) scroller.dispatchEvent(new Event('scroll'));
};
/** Where the block that says `text` is, from the top edge of the view. */
const at = (text: string) => {
  const block = leaves().find((el) => ownText(el).trim() === text);
  if (block === undefined) throw new Error(`no block says ${text}`);
  return topOf(block) - scroller.scrollTop;
};
const blockSaying = (text: string) => leaves().find((el) => ownText(el).includes(text)) as Element;
const marked = () => [...host.querySelectorAll(`.${CHANGED_CLASS}`)].map((el) => ownText(el).trim());
const lines = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => `line ${from + i}`);

beforeEach(() => {
  below = 0;
  above = 0;
  bounce = 0;
  height = VIEW;
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this === scroller) return new DOMRect(0, 0, 100, height);
    const top = this.matches('.combine-markdown') ? above : topOf(this);
    return new DOMRect(0, top - scroller.scrollTop, 100, ownHeight(this));
  });
  globalThis.DOMRect ??= class {
    constructor(readonly x: number, readonly y: number, readonly width: number, readonly height: number) {}
    get top() { return this.y; }
    get bottom() { return this.y + this.height; }
  } as unknown as typeof DOMRect;
});

afterEach(() => {
  for (const reader of readers.splice(0)) reader.dispose();
  keepMarkdownPlaces(HOST, '/work', new Set());
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('a newer revision', () => {
  it('leaves the block being read where it was, whatever was added above it', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(5 * LINE + 7);
    expect(at('line 6')).toBe(-7);
    await draw(reader, ['new ×4', ...lines(1, 3), 'more', ...lines(4, 20)]);
    expect(at('line 6')).toBe(-7);
    await draw(reader, lines(3, 20));
    expect(at('line 6')).toBe(-7);
  });

  it('takes a scroll whose event has not come yet', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(8 * LINE, false);
    await draw(reader, ['new', ...lines(1, 20)]);
    expect(at('line 9')).toBe(0);
  });

  it('stays at the very top when it was there', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    await draw(reader, ['new', ...lines(1, 20)]);
    expect(scroller.scrollTop).toBe(0);
    scroll(60);
    scroll(0);
    await draw(reader, ['newer', 'new', ...lines(1, 20)]);
    expect(scroller.scrollTop).toBe(0);
  });

  it('stays with the block being read at the very bottom, and does not follow the end', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(10_000);
    const top = scroller.scrollTop;
    await draw(reader, lines(1, 30));
    expect(scroller.scrollTop).toBe(top);
  });

  it('stays with a block that was edited, and with the next when it was removed', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(5 * LINE + 7);
    await draw(reader, ['new', ...lines(1, 5), 'line 6, edited', ...lines(7, 20)]);
    expect(at('line 6, edited')).toBe(-7);
    await draw(reader, ['new', ...lines(1, 5), ...lines(7, 20)]);
    expect(at('line 7')).toBe(0);
  });

  it('does not leave the reader past a long block cut short', async () => {
    const reader = mount();
    await draw(reader, [...lines(1, 3), 'a long one ×30', ...lines(5, 20)]);
    scroll(3 * LINE + 400);
    await draw(reader, [...lines(1, 3), 'a long one', ...lines(5, 20)]);
    expect(at('line 5')).toBe(0);
  });

  it.each([['on its own', ''], ['in an item', '- ']])('501: stays with an edited Mermaid block %s, whose labels aren’t its words', async (_name, item) => {
    const chart = (label: string) => `${item}\`\`\`mermaid\nA[${label}] --> B[Stay]\n\`\`\``.replaceAll('\n', `\n${' '.repeat(item.length)}`);
    const reader = mount();
    await draw(reader, [chart('Load'), ...lines(1, 20)]);
    const pre = host.querySelector('pre') as Element;
    putFigure(pre);
    pre.querySelector('svg')!.textContent = 'Labels in another order, and many more of them than there are words in the source.';
    vi.mocked(Element.prototype.getBoundingClientRect).mockImplementation(function (this: Element) {
      if (this === scroller) return new DOMRect(0, 0, 100, height);
      return new DOMRect(0, (this.matches('.combine-markdown') ? above : topOf(this)) - scroller.scrollTop, 100, LINE);
    });
    scroll(7);
    // The first block is gone from its place, so only its words tell which one it is now.
    await draw(reader, ['Something else that is new here', 'And another one', chart('Load it'), ...lines(1, 20)]);
    const now = host.querySelector(item === '' ? 'pre' : 'li') as Element;
    expect(topOf(now) - scroller.scrollTop).toBe(-7);
  });

  describe('501: a figure is laid over a block', () => {
    const code = (words: string) => `\`\`\`mermaid\n${words}\n\`\`\``;
    /** Gives each block a drawing `high` lines high. */
    const laid = (high: number) => (root: Element) => { for (const pre of root.querySelectorAll('pre')) figure(pre, high); };
    const figure = (pre: Element, high: number) => {
      putFigure(pre);
      pre.querySelector('.combine-figure')!.textContent = `×${high}`;
    };
    const drawWith = async (reader: MarkdownReader, source: string[], lay: (root: Element) => void) => {
      const outcome = await renderMarkdown(source.join('\n\n'));
      if (!outcome.ok) throw new Error(outcome.error.message);
      reader.draw(outcome.fragment, null, lay);
    };
    const place = () => topOf(host.querySelector('pre')!) - scroller.scrollTop;

    it('10: before the place is found, so a drawing at the top edge keeps it through an edit', async () => {
      const reader = mount();
      await drawWith(reader, ['a', code('One'), ...lines(1, 20)], laid(8));
      scroll(6 * LINE);
      expect(place()).toBe(-5 * LINE);
      await drawWith(reader, ['a', code('One two'), ...lines(1, 20)], laid(8));
      expect(place()).toBe(-5 * LINE);
      await drawWith(reader, ['new', 'a', code('One two'), ...lines(1, 20)], laid(8));
      expect(place()).toBe(-5 * LINE);
      expect([...host.querySelectorAll(`.${CHANGED_CLASS}`)].map((block) => block.nodeName)).toEqual(['P', 'PRE']);
      scroll(0);
      await drawWith(reader, ['newer', 'a', code('One three'), ...lines(1, 20)], laid(3));
      expect(scroller.scrollTop).toBe(0);
    });

    it('10: and after the blocks were told apart, so it is no change of its own', async () => {
      const reader = mount();
      await drawWith(reader, ['a', code('One')], laid(2));
      const pre = host.querySelector('pre');
      await drawWith(reader, ['a', code('One')], laid(4));
      expect(host.querySelector('pre')).toBe(pre);
      expect(host.querySelector(`.${CHANGED_CLASS}`)).toBeNull();
      const { outerHTML } = (await renderMarkdown(code('One')) as { fragment: DocumentFragment }).fragment.querySelector('pre')!;
      const same = document.createElement('div');
      same.innerHTML = outerHTML;
      expect([reader.same(same.firstElementChild!, null), reader.same(same.firstElementChild!, 'other.md'), reader.same(same, null)]).toEqual([pre, null, null]);
    });

    it('11: a late one above, below and at the edge leaves the reader’s place', async () => {
      const reader = mount();
      await draw(reader, [code('x ×6'), ...lines(1, 20)]);
      scroll(8 * LINE);
      const line = at('line 3');
      reader.change(() => figure(host.querySelector('pre')!, 2));
      expect(at('line 3')).toBe(line);
      // Into the block, and it gets higher.
      scroll(LINE);
      reader.change(() => figure(host.querySelector('pre')!, 9));
      expect(place()).toBe(-LINE);
      // Shorter than what is scrolled past: what is below it is at the edge, not further up.
      scroll(5 * LINE);
      reader.change(() => figure(host.querySelector('pre')!, 3));
      expect(at('line 1')).toBe(0);
      expect(place()).toBe(-3 * LINE);
    });

    it.each([['without a Mermaid block', []], ['with one', [code('One')]]])('18: a place at the end is kept until the margin below the document is there, %s', async (_name, block) => {
      const source = [...block, ...lines(1, 20)];
      below = 24;
      const reader = mount();
      await drawWith(reader, source, laid(4));
      scroll(1e6);
      const end = scroller.scrollTop;
      below = 0;
      const again = mount();
      await drawWith(again, source, laid(4));
      again.change(() => {});
      expect(scroller.scrollTop).toBe(end - 24);
      below = 24;
      again.commit();
      expect(scroller.scrollTop).toBe(end);
    });

    it('11: a late one that makes the document too short for the place leaves the view where it is', async () => {
      const reader = mount();
      await draw(reader, [...lines(1, 6), code('x ×9')]);
      scroll(1e6);
      reader.change(() => figure(host.querySelector('pre')!, 1));
      const top = scroller.scrollTop;
      expect(top).toBe(2 * LINE);
      // It gets longer again, and the view doesn't jump back.
      reader.change(() => figure(host.querySelector('pre')!, 9));
      expect(scroller.scrollTop).toBe(top);
    });

    it('18: a scroll whose event hasn’t come is taken before the change', async () => {
      const reader = mount();
      await draw(reader, [code('x ×6'), ...lines(1, 20)]);
      scroll(10 * LINE, false);
      const line = at('line 5');
      reader.change(() => figure(host.querySelector('pre')!, 2));
      expect(at('line 5')).toBe(line);
    });
  });

  it('starts at the top when nothing of the old one is left', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(200);
    await draw(reader, Array.from({ length: 30 }, (_, i) => `${i * 7919} other words`));
    expect(scroller.scrollTop).toBe(0);
  });

  const tasks = (count: number, name: string) =>
    Array.from({ length: count }, (_, i) => `- [ ] ${name.repeat(1 + (i % 3))} ${String.fromCharCode(97 + i).repeat(4)}`).join('\n');
  it.each([
    ['another task list', tasks(20, 'buy'), tasks(30, 'fix')],
    ['as many other paragraphs', lines(1, 20), Array.from({ length: 20 }, (_, i) => `${i * 7919} other words`)],
  ])('starts at the top of %s', async (_name, before, after) => {
    const reader = mount();
    await draw(reader, before);
    scroll(200);
    await draw(reader, after);
    expect(scroller.scrollTop).toBe(0);
  });

  it('stays with its task when every one of a short list is ticked at once', async () => {
    const list = (box: string) => lines(1, 20).map((line) => `- [${box}] ${line}`).join('\n');
    const reader = mount();
    await draw(reader, list(' '));
    scroll(9 * LINE + 7);
    await draw(reader, list('x'));
    expect(topOf(blockSaying('line 10')) - scroller.scrollTop).toBe(-7);
  });

  it('stays with a task that was ticked, and with the next when it went and another came', async () => {
    const list = (...changed: string[]) => [...lines(1, 9).map((l) => `- [ ] ${l}`), ...changed, ...lines(11, 25).map((l) => `- [ ] ${l}`)].join('\n');
    const reader = mount();
    await draw(reader, list('- [ ] read me'));
    scroll(9 * LINE + 7);
    await draw(reader, list('- [ ] call home', '- [x] read me'));
    expect(topOf(blockSaying('read me')) - scroller.scrollTop).toBe(-7);
    await draw(reader, list('- [ ] unrelated', '- [ ] also new', '- [ ] and this'));
    expect(topOf(blockSaying('line 11')) - scroller.scrollTop).toBe(0);
  });

  it('keeps the place it was clamped to when the document got shorter and longer again', async () => {
    const reader = mount();
    await draw(reader, lines(1, 30));
    scroll(20 * LINE);
    await draw(reader, lines(1, 22));
    expect(at('line 18')).toBe(0);
    await draw(reader, lines(1, 30));
    expect(at('line 18')).toBe(0);
  });

  it('reads a list by its items, nested ones too, and a table by its rows', async () => {
    const list = (...added: string[]) => [...added, ...lines(1, 8), '  - nested', ...lines(9, 20)]
      .map((text) => (text.startsWith(' ') ? text : `- ${text}`)).join('\n');
    const reader = mount();
    await draw(reader, list());
    scroll(8 * LINE + 3);
    expect(at('nested')).toBe(-3);
    await draw(reader, list('new', 'newer'));
    expect(at('nested')).toBe(-3);
    expect(marked()).toEqual(['new', 'newer']);

    const table = (...rows: string[]) => ['| a |', '| - |', ...rows.map((row) => `| ${row} |`)].join('\n');
    const other = mount('q');
    await draw(other, table(...lines(1, 20)));
    scroll(10 * LINE);
    await draw(other, table('new', ...lines(1, 20)));
    expect(at('line 10')).toBe(0);
    expect(marked()).toEqual(['new']);
  });

  it('keeps the nodes of the blocks that did not change, and what is focused or selected in them', async () => {
    const reader = mount();
    await draw(reader, ['one', '[two](https://example.com/)', 'three']);
    const link = host.querySelector('a') as HTMLElement;
    const kept = [...host.querySelectorAll('p')];
    link.focus();
    await draw(reader, ['new', 'one', '[two](https://example.com/)', 'three, edited', 'four']);
    expect(document.activeElement).toBe(link);
    const now = [...host.querySelectorAll('p')];
    expect(now.map((p) => p.textContent)).toEqual(['new', 'one', 'two', 'three, edited', 'four']);
    expect(now.slice(1, 3)).toEqual(kept.slice(0, 2));
    expect(host.children).toHaveLength(1);
  });
});

describe('a line above the document', () => {
  it('moves the document only for a reader at the top', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(5 * LINE);
    above = 28;
    reader.settle();
    expect(at('line 6')).toBe(0);
    above = 0;
    reader.settle();
    expect(at('line 6')).toBe(0);
    scroll(0);
    above = 28;
    reader.settle();
    expect(scroller.scrollTop).toBe(0);
  });
});

describe('a trackpad bounce', () => {
  const bounced = (to: number, by: number) => {
    scroll(to);
    bounce = by;
    scroller.dispatchEvent(new Event('scroll'));
  };

  it.each([['with the view back at rest', true], ['with its last event still to come', false]])(
    'past the end is not the position, %s', async (_name, event) => {
      const reader = mount();
      await draw(reader, lines(1, 20));
      bounced(10_000, 65);
      bounce = 0;
      if (event) scroller.dispatchEvent(new Event('scroll'));
      await draw(reader, lines(1, 30));
      expect(at('line 16')).toBe(0);
    });

  it.each([['during it', 65], ['after it', 0]])(
    'past the end stays with the block at the top edge at rest, when a block comes below that one %s', async (_name, by) => {
      const reader = mount();
      await draw(reader, lines(1, 20));
      bounced(10_000, 65);
      if (by === 0) {
        bounce = 0;
        scroller.dispatchEvent(new Event('scroll'));
      }
      await draw(reader, [...lines(1, 17), 'new ×3', ...lines(18, 20)]);
      bounce = 0;
      expect(at('line 16')).toBe(0);
      scroller.dispatchEvent(new Event('scroll'));
      reader.commit();
      expect(at('line 16')).toBe(0);
    });

  it('past the start is the very top', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(60);
    bounced(0, -30);
    bounce = 0;
    await draw(reader, ['new', ...lines(1, 20)]);
    expect(scroller.scrollTop).toBe(0);
    bounced(0, -30);
    await draw(reader, ['newer', 'new', ...lines(1, 20)]);
    bounce = 0;
    scroller.dispatchEvent(new Event('scroll'));
    expect(scroller.scrollTop).toBe(0);
  });
});

describe('a commit', () => {
  it('does not take the wrapping of the line above, on a resize, for its own doing', async () => {
    const reader = mount();
    above = 28;
    await draw(reader, lines(1, 20));
    scroll(28 + 5 * LINE);
    above = 68;
    reader.settle();
    scroll(68 + 8 * LINE, false);
    reader.commit();
    expect(at('line 9')).toBe(0);
  });

  it('keeps a scroll whose event has not come yet, also when a line above came or went with it', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(5 * LINE);
    scroll(10 * LINE, false);
    reader.commit();
    expect(at('line 11')).toBe(0);
    scroll(6 * LINE, false);
    above = 28;
    reader.commit();
    expect(at('line 7')).toBe(0);
    scroll(28 + 9 * LINE, false);
    above = 0;
    reader.commit();
    expect(at('line 10')).toBe(0);
    scroll(0, false);
    above = 28;
    reader.commit();
    expect(scroller.scrollTop).toBe(0);
  });

  it('is not a scroll when it takes the line above away near the end', async () => {
    const reader = mount();
    above = 28;
    await draw(reader, lines(1, 20));
    scroll(28 + 15 * LINE - 10);
    expect(at('line 16')).toBe(10);
    above = 0;
    reader.commit();
    expect(at('line 16')).toBe(10);
  });
});

describe('a tile that changes height', () => {
  it('comes back to the same place at the end of the document', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(10_000);
    expect(at('line 16')).toBe(0);
    for (const grown of [160, 240]) {
      height = grown;
      scroller.dispatchEvent(new Event('scroll'));
      reader.settle();
    }
    expect(at('line 20')).toBe(240 - LINE);
    height = VIEW;
    reader.settle();
    expect(at('line 16')).toBe(0);
  });

  it('stays where the user scrolled while it was taller', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(10_000);
    height = 200;
    reader.settle();
    scroll(5 * LINE);
    height = VIEW;
    reader.settle();
    expect(at('line 6')).toBe(0);
  });
});

describe('a panel shown again', () => {
  it('comes back to where it was left', async () => {
    await draw(mount(), lines(1, 20));
    scroll(5 * LINE + 7);
    await draw(mount(), lines(1, 20));
    expect(at('line 6')).toBe(-7);
  });

  it('comes back to its block when the document changed meanwhile, and marks nothing', async () => {
    await draw(mount(), lines(1, 20));
    scroll(5 * LINE + 7, false);
    await draw(mount(), ['new', 'newer', ...lines(1, 20)]);
    expect(at('line 6')).toBe(-7);
    expect(marked()).toEqual([]);
  });

  it('keeps the place it was clamped to when the document got shorter meanwhile', async () => {
    await draw(mount(), lines(1, 30));
    scroll(20 * LINE);
    const reader = mount();
    await draw(reader, lines(1, 22));
    expect(at('line 18')).toBe(0);
    await draw(reader, lines(1, 30));
    expect(at('line 18')).toBe(0);
  });

  it('starts at the top when it was left there, or when another panel or a removed one was scrolled', async () => {
    await draw(mount(), lines(1, 20));
    scroll(100);
    await draw(mount('q'), lines(1, 20));
    expect(scroller.scrollTop).toBe(0);
    await draw(mount(), lines(1, 20));
    expect(scroller.scrollTop).toBe(100);
    scroll(0);
    await draw(mount(), lines(1, 20));
    expect(scroller.scrollTop).toBe(0);
    scroll(100);
    mount('q');
    keepMarkdownPlaces(HOST, '/work', new Set(['q']));
    await draw(mount(), lines(1, 20));
    expect(scroller.scrollTop).toBe(0);
  });

  it('comes back after the document was taken away for a while', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(100);
    reader.clear();
    scroller.dispatchEvent(new Event('scroll'));
    await draw(reader, lines(1, 20));
    expect(at('line 6')).toBe(0);
  });

  it('starts another file at its top, also after the panel was away', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20), 'a.md');
    scroll(100);
    reader.clear();
    await draw(reader, [...lines(1, 19), 'another'], 'b.md');
    expect(scroller.scrollTop).toBe(0);
    expect(marked()).toEqual([]);

    scroll(100);
    await draw(mount(), lines(1, 20), 'c.md');
    expect(scroller.scrollTop).toBe(0);
    scroll(100);
    // The panel's own content is another document than any file.
    await draw(mount(), lines(1, 20));
    expect(scroller.scrollTop).toBe(0);
  });

  it('keeps the place in the same file, whatever was in between', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20), 'a.md');
    scroll(100);
    reader.clear();
    await draw(reader, lines(1, 20), 'a.md');
    expect(at('line 6')).toBe(0);
    await draw(mount(), lines(1, 20), 'a.md');
    expect(at('line 6')).toBe(0);
  });

  it('takes no scroll while it has no height, and is back in place once it has', async () => {
    const reader = mount();
    await draw(reader, lines(1, 20));
    scroll(100);
    height = 0;
    scroll(0);
    height = VIEW;
    reader.settle();
    expect(at('line 6')).toBe(0);
  });
});

describe('the marks of changed blocks', () => {
  beforeEach(() => vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] }));

  it('marks none on the first draw, then the new and changed ones for a moment', async () => {
    const reader = mount();
    await draw(reader, ['one', 'two', 'three']);
    expect(marked()).toEqual([]);
    await draw(reader, ['one', 'two, edited', 'three', 'four']);
    expect(marked()).toEqual(['two, edited', 'four']);
    vi.advanceTimersByTime(CHANGED_MS - 1);
    expect(marked()).toHaveLength(2);
    vi.advanceTimersByTime(1);
    expect(marked()).toEqual([]);
  });

  it('gives each change its own time, across quick revisions and a redrawn list', async () => {
    const reader = mount();
    await draw(reader, '- one');
    await draw(reader, '- one\n- two');
    vi.advanceTimersByTime(CHANGED_MS / 2);
    await draw(reader, '- one\n- two\n- three');
    expect(marked()).toEqual(['two', 'three']);
    vi.advanceTimersByTime(CHANGED_MS / 2);
    expect(marked()).toEqual(['three']);
    vi.advanceTimersByTime(CHANGED_MS / 2);
    expect(marked()).toEqual([]);
  });

  it('marks an item for its own text, not for its nested items', async () => {
    const reader = mount();
    await draw(reader, '- one\n- two');
    await draw(reader, '- one\n  - nested\n- two');
    expect(marked()).toEqual(['nested']);
    vi.advanceTimersByTime(CHANGED_MS);
    await draw(reader, '- one\n  - nested\n\n- two');
    expect(marked()).toEqual([]);
  });

  it('leaves no timer behind', async () => {
    const reader = mount();
    await draw(reader, 'one');
    await draw(reader, 'two');
    reader.dispose();
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe('380, 17 to 19: what changed since an older text', () => {
  /** A reader whose drawings are marked against `old`. */
  async function against(old: string | string[]) {
    const reader = mount();
    const changes = new TextChanges();
    changes.against((await drawn([old].flat().join('\n\n'))).root);
    const show = async (source: string | string[]) => {
      const outcome = await renderMarkdown([source].flat().join('\n\n'));
      if (!outcome.ok) throw new Error(outcome.error.message);
      reader.draw(outcome.fragment, null, (root, keys) => changes.lay(root, keys));
    };
    return { reader, changes, show };
  }
  const gone = () => [...host.querySelectorAll('.combine-removed')].map((el) => el.textContent);
  const old = [...lines(1, 5), 'old a ×4', ...lines(6, 9), 'old b ×3', ...lines(10, 20)];

  it('holds the place through a save above, at and below the edge, with a removed block at that edge', async () => {
    const { show } = await against(old);
    await show(lines(1, 20));
    expect(gone()).toEqual(['old a ×4', 'old b ×3']);
    // In the middle of the first that is gone, whose neighbour below is the one read.
    scroll(5 * LINE + 30);
    expect(at('line 6')).toBe(50);
    await show(['new', ...lines(1, 20)]);
    expect(at('line 6')).toBe(50);
    await show(['new', ...lines(1, 18)]);
    expect(at('line 6')).toBe(50);
    // At the edge: the one that is gone comes back, and another goes.
    await show(['new', ...lines(1, 5), 'old a ×4', ...lines(6, 18)]);
    expect([gone(), at('line 6')]).toEqual([['old b ×3', 'line 19', 'line 20'], 50]);
    await show(['new', ...lines(1, 5), ...lines(7, 18)]);
    expect([gone(), at('line 7')]).toEqual([['old a ×4', 'line 6', 'old b ×3', 'line 19', 'line 20'], 50]);
  });

  it('holds it when it is turned on and off', async () => {
    const { reader, changes, show } = await against('');
    changes.against(null);
    await show(lines(1, 20));
    scroll(8 * LINE + 5);
    expect(at('line 9')).toBe(-5);
    const { root } = await drawn(old.join('\n\n'));
    reader.change(() => changes.against(root));
    expect([gone(), at('line 9')]).toEqual([['old a ×4', 'old b ×3'], -5]);
    reader.change(() => changes.against(null));
    expect([gone(), at('line 9')]).toEqual([[], -5]);
  });

  it('comes back to the place kept, also when it is turned on before there is a document', async () => {
    const first = await against(old);
    await first.show(lines(1, 20));
    scroll(9 * LINE);
    const top = at('line 6');
    const next = await against(old);
    next.reader.change(() => next.changes.against(null));
    await next.show(lines(1, 20));
    expect(at('line 6')).toBe(top);
  });

  it('never takes a piece for a block: the same text again leaves every node, and marks nothing as new', async () => {
    vi.useFakeTimers();
    const { show, reader } = await against(['old', 'one two three', '- a\n  - gone too\n- gone\n- b', 'last']);
    const now = ['one 2 three', '- a\n- b', 'last'];
    await show(now);
    const nodes = [...host.querySelectorAll('*')];
    await show(now);
    expect([...host.querySelectorAll('*')]).toEqual(nodes);
    expect(marked()).toEqual([]);
    const { root } = await drawn(now.join('\n\n'));
    expect([...root.children].map((block) => reader.same(block, null)?.nodeName)).toEqual(['P', 'UL', 'P']);
    expect(reader.same(root.children[2]!, null)!.textContent).toBe('last');
    await show([...now, 'more']);
    expect(marked()).toEqual(['more']);
    expect(nodes.every((node) => node.isConnected)).toBe(true);
  });

  it('knows an edited item by its words now, not by those that are gone', async () => {
    const { show } = await against(['- one two three', 'x']);
    await show(['- one two', ...lines(1, 20)]);
    expect(host.querySelector('li')!.textContent).toBe('one two three');
    scroll(LINE / 2);
    // The first says what is struck through now, the second what the item says.
    await show(['- one two three\n- one two!', ...lines(1, 20)]);
    const edited = blockSaying('one two!');
    const top = -LINE / 2;
    expect(edited.getBoundingClientRect().top).toBe(top);
  });

  it('nor by a paragraph of it that is gone', async () => {
    const { show } = await against(['- one\n\n  alpha beta gamma delta', 'x']);
    await show(['- one', ...lines(1, 20)]);
    expect(gone()).toContain('alpha beta gamma delta');
    scroll(LINE / 2);
    // The panel comes back with the marks off, and the text was edited meanwhile.
    await draw(mount(), ['- alpha beta gamma delta\n- one!', ...lines(1, 20)]);
    expect(blockSaying('one!').getBoundingClientRect().top).toBe(-LINE / 2);
  });
});
