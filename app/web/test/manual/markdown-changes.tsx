import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { PanelPort } from '../../src/ipc/port';
import { type AppSettings, SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import type { CommentAnchor, ThreadSpace } from '../../src/model/panelThreads';
import type { FileBase, ScalarValue, SettingsListing } from '../../src/model/panels';
import { passageAt } from '../../src/model/passage';
import { MarkdownDrawing } from '../../src/panels/drawing';
import { showFileChanges } from '../../src/panels/fileBase';
import { drawnText } from '../../src/panels/findInText';
import { MarkdownReader } from '../../src/panels/markdownReader';
import { TextChanges } from '../../src/panels/textChanges';
import { ViewPanel } from '../../src/panels/ViewPanel';
import { renderSource } from '../../src/renderers/lazy';
import { MAX_FILE_BYTES } from '../../src/renderers/outcome';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { listenForShortcut } from '../../src/shell/useGlobalShortcut';
import { type ShellThreads, ThreadStore } from '../../src/shell/usePanelThreads';

const QUERY = new URLSearchParams(location.search);
const T8 = 'hc:t8' as TermId;
const tile = document.getElementById('tile') as HTMLElement;
const checks: Record<string, unknown> = {};
const errors: string[] = [];
/** The links that were pressed. */
const opened: string[] = [];
window.addEventListener('error', (event) => errors.push(event.message));
const check = (name: string, good: boolean, otherwise: unknown) => { checks[name] = good ? 'ok' : otherwise; };
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
const frame = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done, 0)));

const chart = (last: string) => `\`\`\`mermaid\nflowchart LR\n  A[Order] --> B[Pack]\n  B --> C[${last}]\n\`\`\``;
const OLD = `# How a failed request is sent again

A request that fails is sent again at once. We wait twice as long each time, until the cap.

This paragraph says what the first version did, and has a [link](https://example.com/old) to it.

The cap is one minute, see [the notes](https://example.com/notes).

1. The first wait is short.
2. The second one was dropped.
3. A wait is never longer than the cap.
   - It counts for a page.
4. After ten tries it fails for good.

- [ ] Write the text
- [ ] Ask the bakery

| Try | Wait |
| --- | --- |
| 1 | 1 s |
| 2 | 3 s |
| 9 | an hour |

\`\`\`ts
// How long
const wait = base * attempt;
send(request);
\`\`\`

${chart('Van')}

> The cap was asked for after the outage in spring.

${chart('Gone')}

## The end`;
const NOW = `## How a failed request is sent again

A request that fails is sent again after a **short** wait. We wait twice as long each time, until the cap.

The cap is one minute, see [the notes](https://example.com/other).

1. The first wait is short.
2. A wait is never longer than the cap.
   - It counts for all requests of a page.
   - The page says so.
3. After ten tries it fails for good.

- [x] Write the text
- [ ] Ask the bakery

| Try | Wait |
| --- | --- |
| 1 | 1 s |
| 2 | 2 s |
| 3 | 4 s |

\`\`\`ts
// How long
const wait = Math.min(cap, base * 2 ** attempt);
send(request);
\`\`\`

${chart('Bicycle')}

> The cap was asked for after the outage in autumn.

An entirely new paragraph stands here, which nobody wrote before.

## The end`;

const [base, commit] = ['origin/main', '9c1185a5c5e9'];
const settingsOf = (value: ScalarValue): SettingsListing => ({ state: 'loaded', reason: null, values: new Map([['git.base', value]]) } as unknown as SettingsListing);
let settings = settingsOf('');
const port = {
  fetchPanel: async () => ({
    space: '/s', id: 'p', revision: String(revision) as DecimalU64, renderer: 'markdown', source, state: 'validated', error: null,
  }),
  reportRender: async () => true,
  fetchFileBase: async (): Promise<FileBase> => (older === null ? { path: 'docs/plan.md', base, commit, version: { type: 'absent' } }
    : { path: 'docs/plan.md', base, commit, version: { type: 'text', blob: older, text: older } }),
  saveSetting: async (_host: string, _space: string, _key: string, value: ScalarValue) => { settings = settingsOf(value); draw(); return { approved: true }; },
} as unknown as PanelPort;
const offered: ThreadSpace = {
  terminals: [{ id: T8, state: 'running', agent: { state: 'working', word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64 } }],
  agents: [{ id: T8, name: 'codex' }],
  session: { connectionNumber: '1' as DecimalU64, instance: 'core' }, instance: 'core', lastAgent: null,
};
const threads: ShellThreads = { store: new ThreadStore(port as never), space: () => offered };
let source = '';
let revision = 0;
let older: string | null = null;
const root = createRoot(tile);
const panel = () => tile.querySelector('.view-panel') as HTMLElement;
const all = (selector: string) => [...tile.querySelectorAll<HTMLElement>(selector)];

function draw(): void {
  flushSync(() => root.render(
    <ViewPanel hostId={'h' as HostId} space="/s" panelId="p" focused session={1} connected port={port} threads={threads}
      listenForShortcut={listenForShortcut} openUrlPort={{ openUrl: async (url) => void opened.push(url) }} entry={{ kind: 'listed', summary: {
        id: 'p', title: null, renderer: 'markdown', revision: String(revision) as DecimalU64, state: 'validated',
        error: null, createdBy: null, lifetime: 'persistent', file: { path: 'docs/plan.md' },
      } }} settings={settings} />,
  ));
}
async function show(next: string): Promise<void> {
  source = next;
  revision += 1;
  draw();
  while (panel().dataset.shownRevision !== String(revision)) await wait(5);
  await frame();
}
/** Compares with another text, and waits until that is drawn. */
async function before(text: string | null): Promise<void> {
  flushSync(() => showFileChanges('h' as HostId, '/s', 'p', false));
  older = text;
  flushSync(() => showFileChanges('h' as HostId, '/s', 'p', text !== null));
  await renderSource('markdown', text ?? '', MAX_FILE_BYTES);
  await wait(50);
  await frame();
}
const block = (text: string) => all('p, li, tr, h1, h2').filter((el) => !el.matches('.combine-removed *, .combine-removed') && el.textContent!.includes(text)).at(-1)!;
const at = (text: string) => block(text).getBoundingClientRect().top - panel().getBoundingClientRect().top;

/** Records whether `text` stayed within a pixel of where it was over `change`. */
async function stays(name: string, text: string, change: () => Promise<void>): Promise<void> {
  const was = at(text);
  await change();
  check(name, Math.abs(at(text) - was) <= 1, `moved ${at(text) - was}`);
}

/** How long each step takes for two texts, in the panel's own elements. */
async function time(old: string, now: string): Promise<Record<string, unknown>> {
  await before(null);
  await show('x');
  const said: Record<string, unknown> = {};
  const host = document.createElement('div');
  panel().querySelector('.view-panel-content')!.replaceChildren(host);
  const step = async <T,>(name: string, run: () => T | Promise<T>): Promise<T> => {
    const start = performance.now();
    const done = await run();
    said[name] = Math.round(performance.now() - start);
    return done;
  };
  const drawing = async (name: string, text: string) => {
    const outcome = await step(name, () => renderSource('markdown', text, MAX_FILE_BYTES));
    if (!outcome.ok) throw new Error(outcome.error.message);
    return outcome.fragment;
  };
  const changes = new TextChanges();
  const reader = new MarkdownReader(panel(), host, 't' as HostId, '/t', 'p');
  const older = await drawing('render the old text', old);
  reader.draw(await drawing('render the new text', now), null, (root, keys) => changes.lay(root, keys));
  const root = host.firstElementChild!;
  void panel().scrollHeight;
  await frame();
  const text = drawnText(root).plain;
  await step('compare and put in', () => changes.against(older.firstElementChild));
  await step('layout', () => panel().scrollHeight);
  await step('paint', frame);
  said['marks'] = changes.marked.tooMany ? 'too many' : changes.marked.blocks.length;
  said['pieces'] = root.querySelectorAll('.combine-removed').length;
  said['same text'] = drawnText(root).plain === text;
  // A word more at the end of the document.
  const next = await drawing('render a save', `${now}\n\nMore.`);
  let marking = 0;
  await step('draw a save, all of it', () => reader.draw(next, null, (root, keys) => {
    const start = performance.now();
    changes.lay(root, keys);
    marking = performance.now() - start;
  }));
  said['of that the marks'] = Math.round(marking);
  await step('its layout', () => panel().scrollHeight);
  await step('turn off', () => { changes.against(null); void panel().scrollHeight; });
  changes.forget();
  reader.dispose();
  return said;
}

const theme = QUERY.get('preset') ?? (QUERY.has('light') ? 'paper' : null);
if (theme !== null) {
  applyLookToRoot(document.documentElement, resolveLook({
    settings: { ...SETTINGS_DEFAULTS, version: 1, theme: theme as NonNullable<AppSettings['theme']> }, herdr: null, systemDark: false, isFontAvailable: () => true,
  }));
}

/** Comments on parts of a changed diagram and of one that didn't change, and on words, with the marks and without. */
async function comments(filler: readonly string[]): Promise<void> {
  const now = [filler[1], chart('Bicycle'), 'Words that stay here.', chart('Train'), filler[2]].join('\n\n');
  const old = ['Gone first.', filler[1], chart('Lost'), chart('Van'), 'Words that stood here.', chart('Train'), filler[2]].join('\n\n');
  await before(null);
  await show(now);
  panel().scrollTop = 0;
  const outcome = await renderSource('markdown', now, MAX_FILE_BYTES);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const drawing = new MarkdownDrawing(panel().querySelector('.combine-markdown')!, outcome.lines!, 'docs/plan.md', '');
  const node = (nth: number, id: string) => all('.combine-figure')[nth]!.querySelector(`[data-id="${id}"]`)!;
  const on = (nth: number, id: string) => drawing.anchorOf(drawing.partAt(node(nth, id).querySelector('text'))!)!;
  const words = drawing.text.plain.indexOf('stay here');
  const anchors: CommentAnchor[] = [on(0, 'C'), on(1, 'B'), passageAt(drawing.drawn!, words, words + 'stay here'.length)!];
  const { store } = threads;
  flushSync(() => store.receive({ kind: 'thread', hostId: 'h' as HostId, nativeSession: '1' as DecimalU64, space: '/s', panel: 'p', thread: {
    agent: null, hold: null, otherApp: null, requests: [],
    drafts: anchors.map((anchor, i) => ({ id: String(i + 1) as DecimalU64, text: 'Why?', anchor, createdMs: 1, updatedMs: 1 })),
  } }));
  const places = () => JSON.stringify(anchors.map((anchor) => store.place({ hostId: 'h' as HostId, path: '/s' }, 'p', anchor)));
  /** How far each comment's line is from the part it is on. */
  const off = () => [node(0, 'C'), node(1, 'B')].map((part) => {
    const { left, top, right, bottom } = part.getBoundingClientRect();
    const [x, y] = [(left + right) / 2, (top + bottom) / 2];
    return Math.min(...all('.panel-comments-outline[data-look="comment"]').map((line) => {
      const box = line.getBoundingClientRect();
      return Math.max(Math.abs((box.left + box.right) / 2 - x), Math.abs((box.top + box.bottom) / 2 - y));
    }));
  });
  const see = async (name: string, marked: boolean) => {
    await wait(100);
    const said = { places: places(), off: off(), marks: all('.panel-comments-mark').length, gone: all('.combine-removed').length };
    check(name, said.places === was && said.off.every((px) => px <= 2) && said.marks === 3 && said.gone > 0 === marked, said);
  };
  await wait(100);
  const was = places();
  check('three comments have their places', (was.match(/"at":"here"/g) ?? []).length === 3, was);
  await see('comments without the marks', false);
  await before(old);
  await see('comments with the marks', true);
  await before(null);
  await see('comments with the marks off again', false);
  await before(old);
  await see('and on again', true);
}

async function run(): Promise<void> {
  await show(NOW);
  const text = () => drawnText(panel().querySelector('.combine-markdown')!).plain;
  const clean = text();
  const selection = getSelection()!;
  const inside = block('The page says so');
  selection.setBaseAndExtent(inside.firstChild!, 4, inside.firstChild!, 8);
  await before(OLD);
  check('the text is the same', text() === clean, text());
  check('a selection survives the marks', selection.toString() === 'page', selection.toString());
  await show(`${NOW}\n\nMore.`);
  check('and a save elsewhere', selection.toString() === 'page', selection.toString());
  const changed = block('A request that fails');
  selection.setBaseAndExtent(changed.lastChild!, 5, changed.lastChild!, 9);
  const words = selection.toString();
  await show(`${NOW}\n\nMore still.`);
  check('one in a block with marks survives a save elsewhere', words.length === 4 && selection.toString() === words, selection.toString());

  selection.selectAllChildren(panel().querySelector('.combine-markdown')!);
  const copied = selection.toString();
  check('a selection of all has no old words', !/at once|dropped|an hour|first version|base \* attempt/.test(copied) && copied.includes('short'), copied);
  selection.removeAllRanges();

  const filler = Array.from({ length: 30 }, (_, i) => `Paragraph ${i}. ${'Lorem ipsum dolor sit amet, consectetur. '.repeat(1 + (i % 5))}`);
  const tall = `Old and gone. ${'It was a long paragraph. '.repeat(60)}`;
  const doc = (...top: string[]) => [...top, ...filler].join('\n\n');
  await before([...filler.slice(0, 10), tall, ...filler.slice(10), 'Old end.'].join('\n\n'));
  await show(doc());
  panel().scrollTop = 0;
  await frame();
  panel().scrollTop = at('Paragraph 10.') - 150;
  await frame();
  await stays('a save above, with a removed block at the edge', 'Paragraph 10.', () => show(doc('New.', 'More new.')));
  await stays('a save below it', 'Paragraph 10.', () => show(`${doc('New.', 'More new.')}\n\nEnd.`));
  await stays('a save that brings it back', 'Paragraph 10.', () => show([...filler.slice(0, 10), tall, ...filler.slice(10)].join('\n\n')));
  await stays('a save that takes it out again', 'Paragraph 12.', () => show(doc()));
  panel().scrollTop += at('Paragraph 13.') + 10;
  await frame();
  await stays('turning it off', 'Paragraph 13.', () => before(null));
  await stays('turning it on', 'Paragraph 13.', () => before(doc(tall, tall)));
  await comments(filler);
  checks['errors'] = errors.length === 0 ? 'ok' : errors;
}

const live = { show, before, time, all, panel, at, block, opened, OLD, NOW };
(window as unknown as { live: typeof live }).live = live;
const result = document.getElementById('result')!;
if (QUERY.has('live')) {
  result.hidden = true;
  document.body.dataset.ready = 'true';
} else if (QUERY.has('scene')) {
  result.hidden = true;
  void show(NOW).then(() => before(OLD)).then(() => wait(2_200)).then(() => { document.body.dataset.ready = 'true'; });
} else {
  run().catch((cause: unknown) => { checks['failed'] = String(cause); }).finally(() => { result.textContent = JSON.stringify(checks, null, 1); });
}
