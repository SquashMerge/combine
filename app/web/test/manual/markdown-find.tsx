import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { PanelPort } from '../../src/ipc/port';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { RenderOutcome } from '../../src/model/render';
import { ViewPanel } from '../../src/panels/ViewPanel';
import { renderSource } from '../../src/renderers/lazy';
import { listenForShortcut } from '../../src/shell/useGlobalShortcut';

const tile = document.getElementById('tile') as HTMLElement;
const checks: Record<string, unknown> = {};
const errors: string[] = [];
window.addEventListener('error', (event) => errors.push(event.message));

const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
const frame = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done, 0)));

/** Draws a source of any size: the renderer takes 200 KB at a time, so it gets a big one in pieces. */
async function drawAll(source: string): Promise<RenderOutcome> {
  const pieces: string[] = [''];
  let size = 0;
  for (const part of source.split(/\n(?=\S)/)) {
    if (size + part.length > 100_000) {
      pieces.push('');
      size = 0;
    }
    pieces[pieces.length - 1] += `${part}\n`;
    size += part.length;
  }
  const fragment = document.createDocumentFragment();
  let wrapper: Element | null = null;
  for (const piece of pieces) {
    const drawn = await renderSource('markdown', piece);
    if (!drawn.ok) return drawn;
    const next = drawn.fragment.firstElementChild as Element;
    if (wrapper === null) fragment.append((wrapper = next));
    else wrapper.append(...next.childNodes);
  }
  return { ok: true, fragment };
}

let source = '';
let revision = 0;
const root = createRoot(tile);
const port = {
  fetchPanel: async () => ({
    space: '/s', id: 'p', revision: String(revision) as DecimalU64, renderer: 'markdown', source, state: 'validated', error: null,
  }),
  reportRender: async () => true,
} as unknown as PanelPort;
const panel = () => tile.querySelector('.view-panel') as HTMLElement;

async function show(next: string): Promise<void> {
  source = next;
  revision += 1;
  flushSync(() => root.render(
    <ViewPanel hostId={'h' as HostId} space="/s" panelId="p" focused session={1} connected port={port}
      listenForShortcut={listenForShortcut} render={(_, text) => drawAll(text)}
      entry={{
        kind: 'listed',
        summary: {
          id: 'p', title: null, renderer: 'markdown', revision: String(revision) as DecimalU64,
          state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
        },
      }} />,
  ));
  while (panel().dataset.shownRevision !== String(revision)) await wait(5);
  await frame();
}

const input = () => tile.querySelector('.view-panel-find-bar input') as HTMLInputElement;
const said = () => tile.querySelector('.view-panel-find-count')?.textContent;
const key = (name: string, init: KeyboardEventInit = {}) =>
  (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...init }));
const open = () => key('f', navigator.platform.startsWith('Mac') ? { metaKey: true } : { ctrlKey: true });
const mark = () => [...(CSS.highlights.get('combine-find-current') ?? [])][0] as Range | undefined;
const box = (of: Element | Range) => of.getBoundingClientRect();
const check = (name: string, good: boolean, otherwise: unknown) => { checks[name] = good ? 'ok' : otherwise; };

/** Types as a keyboard does, so the browser scrolls to the caret, and returns the longest letter's time to the next frame. */
async function type(text: string): Promise<{ handler: number; frame: number }> {
  const longest = { handler: 0, frame: 0 };
  input().select();
  for (const letter of text) {
    const started = performance.now();
    document.execCommand('insertText', false, letter);
    longest.handler = Math.max(longest.handler, Math.round(performance.now() - started));
    await frame();
    longest.frame = Math.max(longest.frame, Math.round(performance.now() - started));
  }
  return longest;
}

const inView = () => {
  const match = mark();
  if (match === undefined) return false;
  const [at, view, bar] = [box(match), box(panel()), box(tile.querySelector('.view-panel-find-bar') as Element)];
  return at.top >= view.top && at.bottom <= view.bottom && at.left >= view.left && at.right <= view.right
    && !(at.top < bar.bottom && at.right > bar.left);
};

const words = 'Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt. ';

async function run(): Promise<void> {
  const paragraphs = Array.from({ length: 40 }, (_, i) => `Paragraph P${i}. ${words.repeat(1 + (i % 3))}`);
  await show([...paragraphs.slice(0, 20), `\`\`\`\n${'x'.repeat(300)} sideways ${'x'.repeat(100)}\n\`\`\``, ...paragraphs.slice(20)].join('\n\n'));
  const html = panel().querySelector('.combine-markdown')?.innerHTML;
  panel().scrollTop = 700;
  await frame();
  const first = panel().querySelector('.combine-markdown > p') as Element;
  const before = box(first).top;
  open();
  await frame();
  check('opening moves nothing', box(first).top === before && panel().scrollTop === 700, box(first).top - before);
  const bar = () => box(tile.querySelector('.view-panel-find-bar') as Element);
  check('the bar is at the top right of the view', Math.abs(bar().top - box(panel()).top) <= 1
    && bar().right <= box(panel()).left + 8 + panel().clientWidth && bar().right > box(panel()).right - 40, bar());
  check('the focus is in it', document.activeElement === input(), document.activeElement?.nodeName);
  await type('P3');
  check('a match below is brought into view', inView() && mark()?.toString() === 'P3', [mark()?.toString(), said()]);
  const at = panel().scrollTop;
  await type('P30');
  check('one in view scrolls nothing', panel().scrollTop === at && said() === '1 of 1', [panel().scrollTop - at, said()]);
  await type('sideways');
  check('a long code line scrolls sideways', inView(), said());
  panel().scrollTop = 1e6;
  await frame();
  check('the bar stays at the bottom of the document', Math.abs(bar().top - box(panel()).top) <= 1, bar().top - box(panel()).top);
  check('the document is unchanged', panel().querySelector('.combine-markdown')?.innerHTML === html, 'changed');
  key('Escape');
  await frame();
  check('Escape closes it', !input() && CSS.highlights.size === 0, CSS.highlights.size);

  await show(['[link](https://example.com/)', 'a  double  space', '> muted and marked', '```js\n// marked\n```'].join('\n\n'));
  open();
  await frame();
  await type('double space');
  check('two spaces drawn as one are found', said() === '1 of 1' && mark()?.toString() === 'double  space', said());
  await type('double');
  const next = tile.querySelector('[aria-label="Next match"]') as HTMLElement;
  next.focus();
  await show('nothing here');
  check('a button with nothing to go to keeps the focus', document.activeElement === next, document.activeElement?.nodeName);
  (document.activeElement as HTMLElement).blur();
  key('Escape');
  await frame();
  check('Escape closes it with the focus nowhere', !input(), 'open');

  // Below here the view starts well down the window, as it does under a tile's bar: a range with no box is at 0.
  tile.style.marginTop = '60px';
  const skipped: unknown[] = [];
  // Whether a line break is in the middle of the document, where a binary search looks first, depends on the count.
  for (const count of [60, 61, 62, 63]) {
    const highlighted = ['```diff', ...Array.from({ length: count }, (_, i) => `+added ${i}`), '```'].join('\n');
    await show(['word first \u{1F600}', '- **parent**\n  - child', highlighted, 'word last'].join('\n\n'));
    open();
    await frame();
    await type('word');
    if (said() !== '1 of 2' || panel().scrollTop !== 0) skipped.push([count, said(), panel().scrollTop]);
    key('Escape');
    await frame();
  }
  check('a search at the top starts at the first match, over line breaks with no box', skipped.length === 0, skipped);

  /** The number of the highest match whose box ends below the view's top edge, and of two on one line the first. */
  const expected = (text: string): number => {
    const walker = document.createTreeWalker(panel().querySelector('.combine-markdown') as Element, NodeFilter.SHOW_TEXT);
    let n = 0;
    let best = { n: 1, top: Infinity };
    for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
      const { data } = node as Text;
      for (let i = data.toLowerCase().indexOf(text); i >= 0; i = data.toLowerCase().indexOf(text, i + text.length)) {
        n += 1;
        const range = document.createRange();
        range.setStart(node, i);
        range.setEnd(node, i + text.length);
        const { top, bottom } = box(range);
        // Code on a line sits a little higher or lower than the text beside it.
        if (bottom > box(panel()).top && top < best.top - 8) best = { n, top };
      }
    }
    return best.n;
  };
  const wrong: unknown[] = [];
  const cell = `${words.repeat(12)}`;
  for (const row of [`| ${cell} | dolor |`, `| dolor | ${cell} |`]) {
    await show(`${words.repeat(9)}\n\n| a | b |\n| - | - |\n${row}\n${row}\n\n${words.repeat(40)}`);
    const tall = panel().querySelector('tbody tr') as Element;
    const start = panel().scrollTop + box(tall).top - box(panel()).top;
    for (const part of [0.1, 0.3, 0.5, 0.6, 0.9]) {
      panel().scrollTop = start + part * box(tall).height;
      await frame();
      const right = expected('dolor');
      open();
      await frame();
      document.execCommand('insertText', false, 'dolor');
      if (!said()?.startsWith(`${right} of`)) wrong.push([row.slice(0, 9), part, said(), right]);
      key('Escape');
      await frame();
    }
  }
  check('a search inside a tall table row starts at the first match in view', wrong.length === 0, wrong);

  const url = new URLSearchParams(location.search).get('doc');
  const long = url !== null ? await (await fetch(url)).text()
    : Array.from({ length: 5_000 }, (_, i) => `${i % 50 === 0 ? `# Part ${i}\n\n` : ''}- item ${i} with \`code\`. ${words.repeat(2)}`).join('\n');
  await show(long);
  checks['characters drawn'] = panel().querySelector('.combine-markdown')?.textContent?.length;
  panel().scrollTop = panel().scrollHeight / 2;
  await frame();
  open();
  await frame();
  checks['ms for the slowest letter, first text'] = await type('the terminal');
  checks['found'] = said();
  checks['ms for the slowest letter, again'] = await type('dolor');
  checks['ms for the slowest letter, one letter'] = await type('e');
  key('Escape');
  await frame();
  const off: unknown[] = [];
  for (let i = 0; i < 60; i += 1) {
    panel().scrollTop = (panel().scrollHeight * (i + 0.5)) / 61;
    await frame();
    const right = expected('layout');
    open();
    await frame();
    document.execCommand('insertText', false, 'layout');
    const n = Number(said()?.split(' of ')[0]?.replace(',', ''));
    if (!Number.isNaN(n) && n !== right) off.push([i, n, right]);
    key('Escape');
    await frame();
  }
  check('60 places in it start at the first match in view', off.length === 0, off);
  open();
  await frame();
  await type('e');
  const started = performance.now();
  for (let i = 0; i < 20; i += 1) key('Enter');
  checks['ms for 20 steps'] = Math.round(performance.now() - started);
  check('the match is in view', inView(), said());
  const place = panel().scrollTop;
  const top = document.elementFromPoint(box(panel()).left + 60, box(panel()).top + 60) as Element;
  const was = box(top).top;
  let again = performance.now();
  await show(long.replace('\n', '\n\nA new line.\n\n'));
  checks['ms for a new revision, bar open'] = Math.round(performance.now() - again);
  check('the reader stays', !top.isConnected || Math.abs(box(top).top - was) <= 1, [box(top).top - was, panel().scrollTop - place]);
  key('Escape');
  await frame();
  again = performance.now();
  await show(long);
  checks['ms for a new revision, bar shut'] = Math.round(performance.now() - again);

  await show(['# Finding', words, `- [x] a task about dolor\n- \`dolor\` in code`, '```js\nconst dolor = "sit"; // dolor\n```', `> quoted ${words}`].join('\n\n'));
  open();
  await frame();
  await type('dolor');
  key('Enter');
  await frame();
}

run().then(
  () => { checks['errors'] = errors; },
  (cause: unknown) => { checks['stopped'] = String(cause); },
).finally(() => {
  (document.getElementById('result') as HTMLElement).textContent = JSON.stringify(checks, null, 1);
});
