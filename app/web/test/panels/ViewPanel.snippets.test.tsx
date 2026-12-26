import { act, cleanup, fireEvent } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { PanelRequestError, type SnippetResult } from '../../src/model/panels';
import { keepFileChanges, showFileChanges } from '../../src/panels/fileBase';
import { drawnText, findMatches, fold, offsetOf, rangeOf } from '../../src/panels/findInText';
import { passageAt } from '../../src/model/passage';
import { MarkdownDrawing } from '../../src/panels/drawing';
import { keepMarkdownPlaces } from '../../src/panels/markdownReader';
import { RETRY_MS } from '../../src/panels/noteSnippets';
import { loadDiffColour, renderSource } from '../../src/renderers/lazy';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { content, followed, HOST, listed, mountPanel } from '../support/viewPanel';

beforeAll(async () => {
  await renderSource('markdown', 'loaded');
  await loadDiffColour();
});
afterEach(() => {
  cleanup();
  keepMarkdownPlaces(HOST, '/work', new Set());
  keepFileChanges(HOST, '/work', new Set());
});

const url = (tail: string) => `https://github.com/o/r/blob/${'9c'.repeat(20)}/${tail}`;
const found = (first: number, ...lines: string[]): SnippetResult =>
  ({ type: 'lines', first, last: first + lines.length - 1, from: 'project', lines });
const missing: SnippetResult = { type: 'problem', code: 'not_in_project', message: 'This commit isn\'t in this project.' };

const pass = async () => {
  for (let i = 0; i < 8; i += 1) await act(() => new Promise((done) => { setTimeout(done, 0); }));
};
const boxes = () => [...document.querySelectorAll('.combine-snippet')];
const rows = () => [...document.querySelectorAll('.combine-snippet-line')]
  .map((line) => `${line.getAttribute('data-line')} ${line.textContent}`);
const root = () => document.querySelector('.combine-markdown')!;

async function mount(source: string) {
  const port = new MemoryPanelPort();
  let [now, revision] = [source, 1];
  port.autoAnswer(() => content(String(revision), now));
  const panel = mountPanel({ port, render: renderSource, entry: listed('1') });
  await pass();
  return {
    port, panel,
    asked: () => port.snippets.map((send) => send.url),
    async answer(result: SnippetResult | PanelRequestError, i = port.snippets.length - 1) {
      if (result instanceof PanelRequestError) port.snippets[i]!.reject(result);
      else port.snippets[i]!.resolve(result);
      await pass();
    },
    async save(next: string) {
      [now, revision] = [next, revision + 1];
      panel.update({ entry: listed(String(revision)) });
      await pass();
    },
  };
}

describe('snippets below permalinks', () => {
  it('asks only for a link that is alone in its block', async () => {
    const { asked, answer } = await mount([
      url('p.rs#L1'),
      `- [item](${url('li.rs#L1')})`,
      `> <${url('quote.rs#L1')}>`,
      `See ${url('inline.rs#L1')}`,
      `# ${url('heading.rs#L1')}`,
      `| a |\n|---|\n| ${url('cell.rs#L1')} |`,
      url('noline.rs'),
      'https://github.com/o/r/blob/main/branch.rs#L1',
    ].join('\n\n'));
    await answer(missing);
    await answer(missing);
    await answer(missing);
    expect(asked()).toEqual([url('p.rs#L1'), url('li.rs#L1'), url('quote.rs#L1')]);
    expect(boxes()).toHaveLength(3);
  });

  it('shows the lines below the link, and none of them as the document\'s text', async () => {
    const source = `${url('src/a.rs#L2-L3')}\n\n- ${url('b.txt#L7')}\n- after`;
    const { answer } = await mount(source);
    const before = drawnText(root()).text;
    await answer(found(2, 'fn main() {', '}'));
    await answer(found(7, '<script>alert(1)</script> \u202e'));
    expect(rows()).toEqual(['2 fn main() {', '3 }', '7 <script>alert(1)</script> U+202E']);
    expect(boxes()[0]!.querySelector('.combine-snippet-head')!.textContent)
      .toBe('o/r · src/a.rs · lines 2–3from this projectCopy');
    expect(boxes()[0]!.querySelector('.combine-snippet-code .hljs-keyword')?.textContent).toBe('fn');
    expect(document.querySelector('.combine-snippet script')).toBeNull();
    expect(drawnText(root()).text).toBe(before);
  });

  it('copies the file\'s own lines, and says how many more there are', async () => {
    const written = vi.fn(async (_text: string) => {});
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText: written } });
    const { answer } = await mount(url('a.txt#L1-L80'));
    await answer({ type: 'lines', first: 1, last: 80, from: 'project', lines: ['one\u202e', 'two'] });
    expect(boxes()[0]!.querySelector('.combine-snippet-note')!.textContent).toBe('… 78 more lines');
    fireEvent.click(boxes()[0]!.querySelector('button')!);
    await pass();
    expect(written).toHaveBeenCalledWith('one\u202e\ntwo');
    vi.unstubAllGlobals();
  });

  it('keeps lines through a save, and asks again for what it couldn\'t show', async () => {
    const source = `${url('a.txt#L1')}\n\n${url('b.txt#L1')}`;
    const { asked, answer, save } = await mount(source);
    await answer(found(1, 'a'));
    await answer(missing);
    const kept = boxes()[0];
    await save(`${source}\n\nmore`);
    expect(boxes()[0]).toBe(kept);
    expect(boxes()).toHaveLength(2);
    expect(asked()).toEqual([url('a.txt#L1'), url('b.txt#L1'), url('b.txt#L1')]);
    await answer(found(1, 'b'));
    expect(rows()).toEqual(['1 a', '1 b']);
  });

  it('takes a box away when its link no longer stands alone', async () => {
    const link = url('a.txt#L1');
    const { answer, save } = await mount(link);
    await answer(found(1, 'a'));
    await save(`See ${link}`);
    expect(boxes()).toHaveLength(0);
  });

  it('drops an answer for a link the document no longer has', async () => {
    const { answer, save } = await mount(url('a.txt#L1'));
    await save('gone');
    await answer(found(1, 'a'), 0);
    expect(boxes()).toHaveLength(0);
  });

  it('asks again after a reconnect, and nothing while the panel has no such link', async () => {
    const { asked, answer, panel } = await mount(url('a.txt#L1'));
    await answer(new PanelRequestError(null, 'The host disconnected.'));
    expect(boxes()).toHaveLength(0);
    panel.update({ connected: false });
    await pass();
    expect(asked()).toHaveLength(1);
    panel.update({ connected: true, session: 2 });
    await pass();
    expect(asked()).toHaveLength(2);
  });

  it('gives the first 20 links a box', async () => {
    const links = Array.from({ length: 21 }, (_, i) => url(`f${i}.txt#L1`));
    const { asked, answer } = await mount(links.join('\n\n'));
    for (let i = 0; i < 20; i += 1) await answer(found(1, String(i)));
    expect(asked()).toEqual(links.slice(0, 20));
    expect(boxes()).toHaveLength(20);
  });

  it('keeps its boxes, one each, while what changed is marked and unmarked', async () => {
    const [alone, item] = [url('a.txt#L1'), url('b.txt#L1')];
    const now = `${alone}\n\n- ${item}\n- kept\n\nThe end.`;
    // Words that are gone stand beside the first link, a gone line after the second, and a gone link of its own.
    const before = `Once said ${alone}\n\n- ${item}\n\n  A line that is gone.\n- kept\n\n${url('gone.txt#L1')}\n\nThe end.`;
    const port = new MemoryPanelPort();
    port.autoAnswer(() => content('1', now));
    port.autoBase = () => ({ path: 'docs/plan.md', base: 'origin/main', commit: '9c9c', version: { type: 'text', blob: 'b', text: before } });
    mountPanel({ port, render: renderSource, entry: followed('1') });
    await pass();
    port.snippets[0]!.resolve(found(1, 'a'));
    await pass();
    port.snippets[1]!.resolve(found(1, 'b'));
    await pass();
    const [kept, text] = [boxes(), drawnText(root()).text];
    for (const on of [true, false, true]) {
      act(() => showFileChanges(HOST, '/work', 'p', on));
      await pass();
      expect(document.querySelector('.combine-removed') !== null).toBe(on);
      expect(boxes()).toEqual(kept);
      expect(rows()).toEqual(['1 a', '1 b']);
      expect(drawnText(root()).text).toBe(text);
    }
    expect(port.snippets).toHaveLength(2);
  });

  it('asks once for a link that is drawn again while the host looks', async () => {
    const link = url('a.txt#L1');
    const { asked, answer, save } = await mount(link);
    await save(`Saved.\n\n${link}`);
    await answer(found(1, 'a'), 0);
    expect(asked()).toEqual([link]);
    expect(rows()).toEqual(['1 a']);
  });

  it('shows characters with no width by their numbers', async () => {
    const { answer } = await mount(url('a.txt#L1'));
    await answer(found(1, 'a\u00ad\u180e\u200c\u200d\u2060\u2064\u{e0041}b'));
    expect([...document.querySelectorAll('.combine-snippet-hidden')].map((one) => one.textContent))
      .toEqual(['U+00AD', 'U+180E', 'U+200C', 'U+200D', 'U+2060', 'U+2064', 'U+E0041']);
  });

  it('leaves comments, a selection and find as they are with boxes in a paragraph, an item and a quote', async () => {
    const source = `${url('a.txt#L1')}\n\n- ${url('b.txt#L1')}\n- kept\n\n> ${url('c.txt#L1')}\n\nAfter the links.`;
    const { answer } = await mount(source);
    const outcome = await renderSource('markdown', source);
    const lines = outcome.ok ? outcome.lines ?? [] : [];
    const read = () => {
      const { drawn } = new MarkdownDrawing(root(), lines, null, '');
      const text = drawn!.text;
      const at = (words: string) => text.indexOf(words);
      // A selection from the first link over every box to the last words.
      const range = rangeOf(drawnText(root()), 0, drawnText(root()).text.length);
      return {
        text,
        passage: passageAt(drawn!, at('After'), at('After') + 'After the'.length),
        across: offsetOf(drawnText(root()), range.endContainer, range.endOffset),
        found: findMatches(fold(drawnText(root()).text), fold('hidden'), 10).starts.length,
      };
    };
    const before = read();
    for (let i = 0; i < 3; i += 1) await answer(found(1, 'hidden words'));
    expect(boxes()).toHaveLength(3);
    expect(read()).toEqual(before);
    expect(before.found).toBe(0);
  });

  const button = (words: string) =>
    [...document.querySelectorAll('.combine-snippet button')].find((one) => one.textContent === words);
  const said = (code: string, message: string): SnippetResult => ({ type: 'problem', code, message });
  const unapproved: SnippetResult = {
    type: 'problem', code: 'not_approved', message: 'Approve the source.',
    target: { name: 'github', scope: { type: 'host' } },
  };

  it('says nothing of GitHub\'s lines being from this project, and leaves a link no source has', async () => {
    const { answer } = await mount(`${url('a.txt#L1')}\n\n${url('b.txt#L1')}`);
    await answer({ type: 'lines', first: 1, last: 1, from: 'github', lines: ['a'] });
    await answer(said('no_source', 'This commit isn\'t in this project.'));
    expect(boxes()).toHaveLength(1);
    expect(document.querySelector('.combine-snippet-from')).toBeNull();
  });

  it('asks for the sources to be reviewed, and again until they are approved', async () => {
    const reviewed: unknown[] = [];
    const port = new MemoryPanelPort();
    port.autoAnswer(() => content('1', url('a.txt#L1')));
    mountPanel({ port, render: renderSource, entry: listed('1'), onReviewSources: (target) => reviewed.push(target) });
    await pass();
    vi.useFakeTimers();
    try {
      const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
      port.snippets[0]!.resolve(unapproved);
      await tick(0);
      fireEvent.click(button('Review sources')!);
      expect(reviewed).toEqual([{ name: 'github', scope: { type: 'host' } }]);
      await tick(RETRY_MS);
      expect(port.snippets).toHaveLength(2);
      port.snippets[1]!.resolve(found(1, 'a'));
      await tick(0);
      expect(rows()).toEqual(['1 a']);
      await tick(RETRY_MS * 3);
      expect(port.snippets).toHaveLength(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(['github_failed', 'github_timeout'])('asks again when told to after %s', async (code) => {
    const { asked, answer } = await mount(url('a.txt#L1'));
    await answer(said(code, 'GitHub didn\'t give this file.'));
    fireEvent.click(button('Try again')!);
    await pass();
    expect(asked()).toHaveLength(2);
    await answer(found(1, 'a'));
    expect(rows()).toEqual(['1 a']);
  });

  it('keeps the lines only of links the document still has', async () => {
    const [a, b] = [url('a.txt#L1'), url('b.txt#L1')];
    const { asked, answer, save } = await mount(a);
    await answer(found(1, 'a'));
    await save(b);
    await answer(found(1, 'b'));
    await save(a);
    expect(asked()).toEqual([a, b, a]);
    // Nor one answered after its link went.
    await save(b);
    await answer(found(1, 'a'), 2);
    await answer(found(1, 'b'));
    await save(a);
    expect(asked()).toEqual([a, b, a, b, a]);
  });

  it('shows every character Unicode says to ignore by its number', async () => {
    const { answer } = await mount(url('a.txt#L1'));
    await answer(found(1, 'a\u034f\u115f\u17b4\ufe0f\u3164b'));
    expect([...document.querySelectorAll('.combine-snippet-hidden')].map((one) => one.textContent))
      .toEqual(['U+034F', 'U+115F', 'U+17B4', 'U+FE0F', 'U+3164']);
  });

  it('lets one link ask for all while the source waits for approval', async () => {
    const [a, b, c] = [url('a.txt#L1'), url('b.txt#L1'), url('c.txt#L1')];
    const { asked, port } = await mount(`${a}\n\n${b}\n\n${c}`);
    vi.useFakeTimers();
    try {
      const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
      for (let i = 0; i < 3; i += 1) {
        port.snippets[i]!.resolve(unapproved);
        await tick(0);
      }
      await tick(RETRY_MS);
      expect(asked()).toEqual([a, b, c, a]);
      port.snippets[3]!.resolve(unapproved);
      await tick(0);
      await tick(RETRY_MS);
      expect(asked()).toEqual([a, b, c, a, a]);
      port.snippets[4]!.resolve(found(1, 'a'));
      await tick(0);
      expect(asked()).toEqual([a, b, c, a, a, b]);
      port.snippets[5]!.resolve(found(1, 'b'));
      await tick(0);
      expect(asked()).toEqual([a, b, c, a, a, b, c]);
    } finally {
      vi.useRealTimers();
    }
  });

  it('asks nothing more once the panel is closed', async () => {
    const { asked, port, panel } = await mount(url('a.txt#L1'));
    vi.useFakeTimers();
    try {
      // Closed while the host still looks: its answer starts no waiting.
      act(() => panel.view.unmount());
      port.snippets[0]!.resolve(unapproved);
      await act(() => vi.advanceTimersByTimeAsync(RETRY_MS * 3));
      expect(asked()).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('takes the box from a link that no longer counts, though it is still drawn', async () => {
    const links = Array.from({ length: 20 }, (_, i) => url(`f${i}.txt#L1`));
    const { answer, save } = await mount(links.join('\n\n'));
    for (let i = 0; i < 20; i += 1) await answer(found(1, String(i)));
    await save([url('new.txt#L1'), ...links].join('\n\n'));
    await answer(found(1, 'new'));
    expect(boxes()).toHaveLength(20);
    expect(rows()).not.toContain('1 19');
  });
});
