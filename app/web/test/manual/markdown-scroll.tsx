import { flushSync } from 'react-dom';
import { createRoot, type Root } from 'react-dom/client';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { PanelPort } from '../../src/ipc/port';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelEntry } from '../../src/model/panels';
import { CHANGED_MS } from '../../src/panels/markdownReader';
import { ViewPanel } from '../../src/panels/ViewPanel';
import { listenForShortcut } from '../../src/shell/useGlobalShortcut';

const tile = document.getElementById('tile') as HTMLElement;
const checks: Record<string, unknown> = {};
const errors: string[] = [];
window.addEventListener('error', (event) => errors.push(event.message));

const frame = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done, 0)));
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));

let source = '';
let revision = 0;
let root: Root | null = null;
const port = {
  fetchPanel: async () => ({
    space: '/s', id: 'p', revision: String(revision) as DecimalU64, renderer: 'markdown', source, state: 'validated', error: null,
  }),
  reportRender: async () => true,
} as unknown as PanelPort;

function commit(failed = false): void {
  const entry: PanelEntry = {
    kind: 'listed',
    summary: {
      id: 'p', title: null, renderer: 'markdown', revision: String(revision) as DecimalU64,
      state: failed ? 'failed' : 'validated',
      error: failed ? { code: 'too_large', message: 'The source is too large.', line: null, column: null, snippet: null } : null,
      createdBy: null, lifetime: 'persistent',
    },
  };
  root ??= createRoot(tile);
  flushSync(() => root?.render(
    <ViewPanel hostId={'h' as HostId} space="/s" panelId="p" focused entry={entry} session={1} connected port={port}
      listenForShortcut={listenForShortcut} />,
  ));
}

const panel = () => tile.querySelector('.view-panel') as HTMLElement;
async function show(next: string): Promise<void> {
  source = next;
  revision += 1;
  commit();
  while (panel().dataset.shownRevision !== String(revision)) await wait(5);
  await frame();
}
function hide(): void {
  flushSync(() => root?.unmount());
  root = null;
}
async function scroll(to: number): Promise<void> {
  panel().scrollTop = to;
  await frame();
}

const block = (text: string) =>
  [...panel().querySelectorAll('p, li, tr, h2, pre')].filter((el) => el.textContent?.includes(text)).at(-1) as HTMLElement;
const at = (text: string) => block(text).getBoundingClientRect().top - panel().getBoundingClientRect().top;
/** The name of the block at the top edge of the view: the one being read. */
const topmost = (name: RegExp) => {
  const edge = panel().getBoundingClientRect().top;
  const found = [...panel().querySelectorAll('p, li')].find((el) => el.getBoundingClientRect().bottom > edge);
  return name.exec(found?.textContent ?? '')?.[0] ?? 'none';
};
const marked = () => [...panel().querySelectorAll('.combine-changed')].map((el) => el.textContent?.trim().slice(0, 20));

const words = 'Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore. ';
const paragraphs = Array.from({ length: 30 }, (_, i) => `Paragraph P${i}. ${words.repeat(1 + (i % 3))}`);
const doc = (...top: string[]) => [...top, ...paragraphs].join('\n\n');

/** Records whether `text` stayed within a pixel of where it was over `change`. */
async function stays(name: string, text: string, change: () => Promise<void> | void): Promise<void> {
  const before = at(text);
  await change();
  await frame();
  const after = at(text);
  checks[name] = Math.abs(after - before) <= 1 ? 'ok' : `moved ${after - before}`;
}

/** An image whose height the page learns only once it has decoded it. */
function picture(): string {
  const canvas = document.createElement('canvas');
  canvas.width = 200;
  canvas.height = 150;
  canvas.getContext('2d')?.fillRect(0, 0, 200, 150);
  return `![a picture](${canvas.toDataURL('image/png')})`;
}

/** Focus that scrolls to a link below the fold, with the re-render App makes for it on `focusin`. */
async function focusBelow(): Promise<void> {
  await show(`${doc()}\n\n[far](https://example.com/far)`);
  for (const [name, soon] of [['at once', (run: () => void) => run()], ['in a microtask', queueMicrotask], ['in a task', setTimeout]] as const) {
    await scroll(300);
    const link = [...panel().querySelectorAll('a')].at(-1) as HTMLElement;
    const again = () => soon(() => commit());
    tile.addEventListener('focusin', again, { once: true });
    link.focus();
    await frame();
    await frame();
    const top = at('far');
    checks[`focus below the fold, re-rendered ${name}`] = top >= 0 && top < panel().clientHeight ? 'ok' : `at ${top}`;
    link.blur();
  }
}

/**
 * Wheel input while the panel re-renders on every frame. Scripted `wheel` events scroll nothing, so
 * the checker sends real ones when it can: `window.webkit.messageHandlers.wheel` gets the count of
 * 20 px steps down, or `'flick'` for one trackpad scroll, with its phases, of 600 px.
 */
const native = (window as unknown as {
  webkit?: { messageHandlers?: { wheel?: { postMessage: (steps: number | 'flick') => void } } };
}).webkit?.messageHandlers?.wheel;

async function wheel(): Promise<void> {
  if (native === undefined) {
    checks['wheel'] = 'not run: no native wheel here';
    return;
  }
  await scroll(100);
  let running = true;
  let commits = 0;
  const each = () => {
    if (!running) return;
    commit();
    commits += 1;
    setTimeout(each, 4);
  };
  each();
  native.postMessage(40);
  await wait(1_500);
  running = false;
  checks['40 wheel steps of 20 px while re-rendering'] =
    Math.abs(panel().scrollTop - 900) <= 1 && commits > 50 ? 'ok' : `${panel().scrollTop - 100} px, ${commits} commits`;
}

/**
 * A trackpad scroll into the end, which bounces, then a new revision: paragraphs added at the end,
 * or one put in just below the block at the top edge, once the bounce is over or while the view springs back.
 */
async function bounce(every: number, insert: 'at the end' | 'below the edge', during = false): Promise<void> {
  const name = `a bounce at the end, ${every === 0 ? 'no re-render' : `re-rendered every ${every} ms`}, `
    + `then text ${insert}${during ? ' while it lasts' : ''}`;
  if (native === undefined) {
    checks[name] = 'not run: no native wheel here';
    return;
  }
  const short = Array.from({ length: 60 }, (_, i) => `- Short S${i}.`);
  await show(short.join('\n'));
  await scroll(1e6);
  const end = panel().scrollTop;
  const edge = topmost(/S\d+\./);
  const top = at(edge);
  const n = Number(edge.slice(1, -1));
  const next = insert === 'at the end' ? [...short, `- ${words.repeat(20)}`]
    : [...short.slice(0, n + 1), `- ${words.repeat(5)}`, ...short.slice(n + 1)];
  await scroll(end - 200);
  const timer = every === 0 ? undefined : setInterval(() => commit(), every);
  let furthest = 0;
  let past = () => {};
  const reached = new Promise<void>((done) => { past = done; });
  const follow = () => {
    const now = panel().scrollTop;
    // Turned back, so the fingers are off: what follows is the bounce alone.
    if (now < furthest - 1 && now > end + 10) past();
    furthest = Math.max(furthest, now);
  };
  panel().addEventListener('scroll', follow);
  native.postMessage('flick');
  await Promise.race([during ? reached : wait(2_000), wait(2_000)]);
  const drawnAt = panel().scrollTop - end;
  await show(next.join('\n'));
  if (during) await wait(1_500);
  clearInterval(timer);
  panel().removeEventListener('scroll', follow);
  const off = at(edge) - top;
  checks[name] = Math.abs(off) <= 1 && furthest > end + 5 && (!during || drawnAt > 5) ? 'ok'
    : `moved ${off}, bounced ${furthest - end}, drawn at ${drawnAt}`;
}

async function run(): Promise<void> {
  await show(doc());
  checks['first draw at the top, unmarked'] = panel().scrollTop === 0 && marked().length === 0 ? 'ok' : 'no';
  await show(doc('Added while at the top.'));
  checks['at the top stays there'] = panel().scrollTop === 0 ? 'ok' : panel().scrollTop;

  await scroll(733);
  const reading = topmost(/P\d+\./);
  await stays('blocks added above', reading, () => show(doc('Added.', '## More', words.repeat(5))));
  checks['marks'] = marked();
  await stays('blocks removed above', reading, () => show(doc()));
  await stays('several revisions in a row', reading, async () => {
    for (let i = 1; i <= 12; i += 1) await show(doc(...Array.from({ length: i }, (_, n) => `Step ${n}. ${words}`)));
  });
  await stays('a failure line comes', reading, () => { revision += 1; commit(true); });
  await stays('and goes', reading, () => show(doc()));
  await stays('the tile gets narrower', reading, async () => { tile.style.width = '330px'; await frame(); });
  await stays('and wider', reading, async () => { tile.style.width = '460px'; await frame(); });
  await stays('the tile is hidden and shown', reading, async () => {
    tile.style.display = 'none';
    await frame();
    tile.style.display = '';
    await frame();
  });

  const link = '[a link](https://example.com/)';
  await show(doc(link));
  await scroll(500);
  const anchor = panel().querySelector('a') as HTMLElement;
  anchor.focus({ preventScroll: true });
  await show(doc('Before.', link));
  checks['focus kept'] = document.activeElement === anchor ? 'ok' : 'lost';

  await scroll(733);
  const name = topmost(/P\d+\./);
  await stays('the tab is hidden and shown', name, async () => { hide(); await frame(); await show(doc('Before.', link)); });
  await stays('and shown after a change, with a picture above', name, async () => {
    hide();
    await show(doc(picture(), 'Before.', link));
    await wait(300);
  });
  checks['picture drawn'] = (panel().querySelector('img')?.getBoundingClientRect().height ?? 0) > 100 ? 'ok' : 'no';
  checks['no marks when shown again'] = marked().length === 0 ? 'ok' : marked();

  await scroll(1e6);
  const end = panel().scrollTop;
  await show(doc(picture(), 'Before.', link) + `\n\n${words.repeat(9)}`);
  checks['at the bottom stays with its block'] = Math.abs(panel().scrollTop - end) <= 1 ? 'ok' : panel().scrollTop - end;

  await scroll(1e6);
  const bottom = panel().scrollTop;
  tile.style.height = '600px';
  await frame();
  await frame();
  const grown = panel().scrollTop;
  tile.style.height = '300px';
  await frame();
  await frame();
  checks['the tile grows at the bottom and shrinks back'] =
    grown < bottom && Math.abs(panel().scrollTop - bottom) <= 1 ? 'ok' : [bottom, grown, panel().scrollTop];

  await focusBelow();
  await wheel();
  for (const every of [0, 50, 200]) await bounce(every, 'at the end');
  for (const every of [0, 50]) await bounce(every, 'below the edge');
  await bounce(0, 'at the end', true);
  await bounce(0, 'below the edge', true);

  const items = (from: number) => Array.from({ length: 80 }, (_, i) => `- [${(i + from) % 2 ? 'x' : ' '}] item I${i}.${i === 40 ? '\n  - nested' : ''}`).join('\n');
  await show(items(0));
  await scroll(900);
  const item = topmost(/I\d+\./);
  await wait(CHANGED_MS + 100);
  checks['marks gone'] = marked().length === 0 ? 'ok' : marked();
  await stays(`inside a list (${item})`, item, () => show(`- a new item\n- another\n${items(0)}`));
  checks['list marks'] = marked();

  const long = Array.from({ length: 6_000 }, (_, i) => `- row ${i} of a long list`).join('\n');
  await show(long);
  await scroll(50_000);
  const started = performance.now();
  await show(`- new\n${long}`);
  checks['long list redraw ms'] = Math.round(performance.now() - started);

  await show([
    '## Release', 'An unchanged paragraph with https://example.com/a and SPEC.md.',
    '- [ ] open task\n- [x] done task\n- plain item\n  - [x] nested task\n\n1. [ ] numbered\n2. second',
    '```go\nfunc main() {}\n```', '| a | b |\n| - | - |\n| 1 | 2 |\n| 3 | 4 |', '> quoted',
  ].join('\n\n'));
  await show([
    '## Release 2', 'An unchanged paragraph with https://example.com/a and SPEC.md.',
    '- [ ] open task\n- [x] done task, edited\n- plain item\n  - [x] nested task, edited\n\n1. [ ] numbered\n2. second',
    '```go\nfunc main() { run() }\n```', '| a | b |\n| - | - |\n| 1 | 2 |\n| 3 | 5 |', '> quoted, edited',
  ].join('\n\n'));
  tile.style.height = '460px';
  await frame();
}

run().then(
  () => { checks['errors'] = errors; },
  (cause: unknown) => { checks['stopped'] = String(cause); },
).finally(() => {
  (document.getElementById('result') as HTMLElement).textContent = JSON.stringify(checks, null, 1);
});
