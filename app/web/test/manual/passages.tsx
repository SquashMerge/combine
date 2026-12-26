import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { PanelPort } from '../../src/ipc/port';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import { resolveLook } from '../../src/model/look';
import type { CommentAnchor, PanelDraft, PanelRequest, PanelThread, PartAnchor, PassageAnchor, ThreadMessage, ThreadSpace } from '../../src/model/panelThreads';
import { passageAt } from '../../src/model/passage';
import { DiagramDrawing } from '../../src/panels/diagramParts';
import { MarkdownDrawing } from '../../src/panels/drawing';
import { rangeOf } from '../../src/panels/findInText';
import { AskButton, RequestThread } from '../../src/panels/RequestThread';
import { ViewPanel } from '../../src/panels/ViewPanel';
import { renderSource } from '../../src/renderers/lazy';
import { MAX_FILE_BYTES } from '../../src/renderers/outcome';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { listenForShortcut } from '../../src/shell/useGlobalShortcut';
import { type ShellThreads, ThreadStore } from '../../src/shell/usePanelThreads';

const QUERY = new URLSearchParams(location.search);
const scene = QUERY.get('scene');
const HOST = 'h' as HostId;
const SPACE = { hostId: HOST, path: '/s' };
const T8 = 'hc:t8' as TermId;
const AGENT = { terminal: T8, app: 'codex' };
const FILE = 'docs/plan.md';

const checks: Record<string, unknown> = {};
const errors: string[] = [];
window.addEventListener('error', (event) => errors.push(event.message));
const check = (name: string, good: boolean, otherwise: unknown) => { checks[name] = good ? 'ok' : otherwise; };
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
const frame = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done, 0)));

const PLAN = `# Retries

A request that fails is sent again. We wait twice as long each time, and then try again until the cap. The cap is one minute, which a person at the screen still takes for the same request.

- The first wait is short.
- A wait is never longer than the cap.
  - The cap counts for all requests of a page together.
- After ten tries the request fails for good, and the page says so with what the server answered last.

| Try | Wait |
| - | - |
| 1 | 1 s |
| 2 | 2 s |

\`\`\`ts
const wait = Math.min(cap, base * 2 ** attempt);
if (attempt > 10) throw new RequestFailed(last);
\`\`\`

> The cap was asked for by the people who run the servers, after the outage in spring.

The page shows a line while it waits. It goes when the answer comes, and it takes no focus from what the user is typing.`;

const FLOW = `flowchart TD
  A["A request comes in"] --> B{"Is it a retry?"}
  B -->|yes| C["Wait twice as long"]
  B -->|no| D["Send it"]
  subgraph S["The server"]
    D --> E[("Store")]
  end
  C --> D`;

const chart = (...rows: string[]) => ['```mermaid', ...rows, '```'].join('\n');
const ORDER = chart('flowchart TD', '  A[Order comes in] --> B{In stock?}', '  B -->|yes| C[Pack it]', '  B -->|no| D[Bake tonight]', '  D --> C', '  C --> E[Van leaves]');
const WIDE = chart('flowchart LR', ...['Mix', 'Knead', 'Rest an hour', 'Shape', 'Rest again', 'Score', 'Bake', 'Cool', 'Slice', 'Pack'].map((step, i, all) => `  s${i}[${step}]${i + 1 < all.length ? ` --> s${i + 1}` : ''}`));
const BROKEN = chart('sequenceDiagram', '  Shop->>Bakery: 40 loaves', '  Bakery->>');
const HIGH = chart('flowchart TD', ...Array.from({ length: 14 }, (_, i) => `  t${i}[Task ${i + 1}] --> t${i + 1}[Task ${i + 2}]`));
const MANY = chart('flowchart TD', `  ${Array.from({ length: 23 }, (_, i) => `a${i}`).join(' & ')} --> ${Array.from({ length: 22 }, (_, i) => `b${i}`).join(' & ')}`);
const NOTE = ['# The bakery round', 'An order is packed the same day when the loaf is on the shelf.', ORDER,
  'The van leaves at six. Later orders wait for the next one.', '- The dough takes a day.', WIDE, 'Below the wide one.', BROKEN, 'Below the broken one.', MANY,
  ...Array.from({ length: 12 }, (_, i) => `Remark ${i + 1} on the round, which nobody has to read.`)].join('\n\n');

const port = {
  fetchPanel: async () => ({
    space: '/s', id: 'p', revision: String(revision) as DecimalU64, renderer, source, state: 'validated', error: null,
  }),
  reportRender: async () => true,
  savePanelDraft: async () => ({ id: '99' as DecimalU64, differs: false }),
  actOnPanelThread: async () => {},
} as unknown as PanelPort;
const store = new ThreadStore(port);
const offered: ThreadSpace = {
  terminals: [{ id: T8, state: 'running', agent: { state: 'working', word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64 } }],
  agents: [{ id: T8, name: 'codex' }],
  session: { connectionNumber: '1' as DecimalU64, instance: 'core' }, instance: 'core', lastAgent: null,
};
const threads: ShellThreads = { store, space: () => offered };

let source = '';
let renderer: 'markdown' | 'mermaid' = 'markdown';
let revision = 0;
let height: number | string = '100vh';
let away = false;
const root = createRoot(document.getElementById('root')!);
const panel = () => document.querySelector('.view-panel') as HTMLElement;
const all = (selector: string) => [...document.querySelectorAll<HTMLElement>(selector)];
const marks = () => all('.panel-comments-mark');
const card = () => document.querySelector<HTMLElement>('.panel-comments-card');
const box = (of: Element | Range) => of.getBoundingClientRect();

function draw(): void {
  flushSync(() => root.render(
    <div className="tile" data-tile-id="t" aria-current="true" style={{ height, boxSizing: 'border-box', width: '100%' }}>
      <div className="tile-bar"><div role="tablist"><button type="button" role="tab" aria-selected>Plan</button></div>
        <AskButton threads={threads} space={SPACE} panel="p" /></div>
      <div className="tile-body">
        {!away && <ViewPanel hostId={HOST} space="/s" panelId="p" focused session={1} connected port={port} threads={threads}
          listenForShortcut={listenForShortcut} entry={{ kind: 'listed', summary: {
            id: 'p', title: null, renderer, revision: String(revision) as DecimalU64, state: 'validated',
            error: null, createdBy: null, lifetime: 'persistent', file: { path: FILE },
          } }} />}
      </div>
      <RequestThread threads={threads} space={SPACE} panel="p" title="Plan" offline={null} sendHint="⌘↵ to send" />
    </div>,
  ));
}

async function show(next: string, by: typeof renderer = 'markdown'): Promise<void> {
  source = next;
  renderer = by;
  revision += 1;
  draw();
  while (panel().dataset.shownRevision !== String(revision)) await wait(5);
  await frame();
}

/** The comment on what `from` draws, from `first` to the end of the next `last`. */
async function on(from: string, first: string, last = first): Promise<PassageAnchor> {
  const outcome = await renderSource('markdown', from, MAX_FILE_BYTES);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const { drawn: note } = new MarkdownDrawing(outcome.fragment.firstElementChild!, outcome.lines ?? [], FILE, '');
  const start = note!.text.indexOf(first);
  if (start < 0) throw new Error(`no ${first}`);
  return passageAt(note!, start, note!.text.indexOf(last, start) + last.length)!;
}

const diagram = () => new DiagramDrawing(panel().querySelector('.combine-mermaid')!, '');
const part = (id: string, kind: PartAnchor['kind'] = 'node') => diagram().anchorOf({ kind, id })!;
const outlines = (look: string) => all(`.panel-comments-outline[data-look="${look}"]`);
/** The comments on the drawn diagram. */
const onParts = () => push([
  sent('1', 'waiting', part('B'), 'How does it know?', agent('question', 'By the header, or by the count?')),
  sent('2', 'done', part('C'), 'Up to when?', agent('done', 'The label says so now.')),
], [draft('3', part('S', 'group'), 'Which one?')]);

const user = (text: string): ThreadMessage => ({ from: 'user', text, atMs: 1, queuedMs: 1, delivery: 'sent' });
const agent = (kind: 'reply' | 'question' | 'done', text: string): ThreadMessage => ({ from: 'agent', text, atMs: 2, kind, by: AGENT });
const sent = (id: string, phase: PanelRequest['phase'], anchor: CommentAnchor, text: string, ...answers: ThreadMessage[]): PanelRequest => ({
  id: id as DecimalU64, origin: 'user', reached: true, phase, progress: null, messages: [user(text), ...answers], createdMs: 1, updatedMs: 2, anchor,
});
const draft = (id: string, anchor: CommentAnchor, text: string): PanelDraft => ({ id: id as DecimalU64, text, anchor, createdMs: 1, updatedMs: 1 });
async function push(requests: PanelRequest[], drafts: PanelDraft[] = []): Promise<void> {
  const thread: PanelThread = { agent: AGENT, hold: null, otherApp: null, requests, drafts };
  flushSync(() => store.receive({ kind: 'thread', hostId: HOST, nativeSession: '1' as DecimalU64, space: '/s', panel: 'p', thread }));
  await frame();
}

const press = async (element: Element) => {
  element.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 }));
  element.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, button: 0 }));
  element.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
  await frame();
};
const key = (name: string, init: KeyboardEventInit = {}) =>
  (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...init }));
async function find(text: string): Promise<void> {
  key('f', { metaKey: true });
  await frame();
  document.execCommand('insertText', false, text);
  await frame();
}

/** Selects what is drawn from `first` to the end of the next `last`. */
async function select(first: string, last = first): Promise<void> {
  const drawing = new MarkdownDrawing(panel().querySelector('.combine-markdown')!, [], null, '');
  const { plain } = drawing.text;
  const from = plain.indexOf(first);
  const range = rangeOf(drawing.text, from, plain.indexOf(last, from) + last.length);
  document.getSelection()!.setBaseAndExtent(range.startContainer, range.startOffset, range.endContainer, range.endOffset);
  await wait(50);
  await frame();
}

const LONG = Array.from({ length: 14 }, (_, i) => `Point ${i + 1}: the wait is there for the servers, and a person would rather be told than wait for it.`).join('\n');

async function comments(): Promise<void> {
  await push([
    sent('1', 'waiting', await on(PLAN, 'We wait twice as long', 'until the cap.'), 'Say what the first wait is.', agent('question', 'One second, or half of one?')),
    sent('2', 'working', await on(PLAN, 'A wait is never', 'cap.'), 'Is that so for a page in the background?'),
    sent('3', 'done', await on(PLAN, 'const wait', 'attempt);'), 'Add a little chance.', agent('done', 'Added up to 20 percent to each wait.')),
  ], [draft('4', await on(PLAN, '2 s'), 'And the third?'), draft('5', await on(PLAN, 'people who run'), 'Who?')]);
}

async function picture(name: string): Promise<void> {
  document.getElementById('result')!.style.display = 'none';
  if (name.startsWith('diagram')) {
    await show(FLOW, 'mermaid');
    await onParts();
    if (name === 'diagram-card') await press(marks()[0]!);
    if (name === 'diagram-pick') await press(panel().querySelector('[data-id="D"] text')!);
    if (name === 'diagram-changed') {
      await show(FLOW.replace('Wait twice as long', 'Wait up to a minute').replace(/ {2}subgraph[^]*end\n/, ''), 'mermaid');
      await press(marks()[1]!);
    }
    return;
  }
  if (name.startsWith('note')) {
    await show(NOTE);
    if (name === 'note-source') await press(panel().querySelectorAll('.combine-figure-source')[0]!);
    if (name === 'note-limits') panel().scrollTop = panel().querySelectorAll<HTMLElement>('pre')[1]!.offsetTop - 60;
    if (name === 'note-comments') {
      await push([sent('1', 'waiting', await on(NOTE, 'Bake tonight'), 'Who bakes on Sunday?', agent('question', 'The same team, or a stand-in?')),
        sent('2', 'done', await on(NOTE, 'leaves at six'), 'Say from where.', agent('done', 'It does now.'))]);
      await press(marks()[0]!);
    }
    if (name === 'note-find') await find('Pack');
    await frame();
    return;
  }
  await show(PLAN);
  if (name === 'marks') await comments();
  else if (name === 'group') {
    const line = await on(PLAN, 'The first wait');
    await push([
      sent('1', 'done', line, 'How short?', agent('done', 'It says one second now.')),
      sent('2', 'waiting', await on(PLAN, 'first wait is short'), 'Name the setting too.', agent('question', 'The one in the config file?')),
    ], [draft('3', await on(PLAN, 'short.'), 'Shorter than a second?')]);
    await press(marks()[0]!);
  } else if (name === 'long') {
    await push([sent('1', 'waiting', await on(PLAN, 'The page shows', 'typing.'), LONG, agent('question', LONG)),
      sent('2', 'working', await on(PLAN, 'The page shows a line'), LONG)]);
    panel().scrollTop = 1e6;
    await frame();
    await press(marks()[0]!);
  } else if (name === 'find') {
    await comments();
    await find('cap');
  } else if (name === 'changed') {
    const gone = await on(PLAN, 'After ten tries', 'answered last.');
    await push([sent('1', 'done', await on(PLAN, 'We wait twice as long each time'), 'Too vague.', agent('done', 'It names the numbers now.')),
      sent('2', 'working', gone, 'Ten is a lot.')]);
    await show(PLAN.replace('We wait twice as long each time', 'We wait 1, 2, 4 and then 8 seconds')
      .replace(/- After ten tries.*\n/, '').replace('| Try | Wait |', '| Attempt | Wait |').replace('  - The cap counts for all requests of a page together.\n', ''));
    await press(QUERY.has('card') ? marks()[0]! : all('.request-line button[aria-expanded]')[0]!);
  } else if (name === 'select') {
    await comments();
    await select('The first wait', 'longer than');
  } else if (name === 'box') {
    await comments();
    await select('people who run the servers');
    await press(all('.panel-comments-add')[0]!);
  }
}

async function run(): Promise<void> {
  height = 420;
  await show(PLAN);
  const document_ = () => panel().querySelector('.combine-markdown') as HTMLElement;
  const before = { height: panel().scrollHeight, text: box(document_()).height };
  panel().scrollTop = 200;
  await frame();
  const place = () => box(document_()).top;
  const at = place();
  await comments();
  check('marks change no height and scroll nothing', panel().scrollHeight === before.height && box(document_()).height === before.text && place() === at,
    [before, panel().scrollHeight, box(document_()).height, place() - at]);
  check('five marks', marks().length === 5, marks().length);
  const lineTop = (words: string) => box([...document_().querySelectorAll('p, li, td, blockquote p')].find((p) => p.textContent!.startsWith(words))!).top;
  check('a mark is beside its line', Math.abs(box(marks()[1]!).top - lineTop('A wait is never')) <= 3, box(marks()[1]!).top - lineTop('A wait is never'));
  check('no mark is over the text', marks().every((mark) => box(mark).left >= box(document_()).right), marks().map((mark) => box(mark).left - box(document_()).right));
  check('open passages are tinted', CSS.highlights.get('combine-comment')?.size === 4, CSS.highlights.get('combine-comment')?.size);

  const inView = (element: Element) => box(element).top >= box(panel()).top - 1 && box(element).bottom <= box(panel()).top + panel().clientHeight + 1;
  const outside: unknown[] = [];
  for (const [i, mark] of marks().entries()) {
    mark.scrollIntoView({ block: 'center' });
    await frame();
    const top = panel().scrollTop;
    await press(mark);
    if (card() === null || !inView(card()!) || panel().scrollTop !== top || panel().scrollHeight !== before.height || document.activeElement !== mark) {
      outside.push([i, card() && box(card()!).toJSON(), panel().scrollTop - top, panel().scrollHeight - before.height]);
    }
    key('Escape');
    await frame();
    if (card() !== null || document.activeElement !== mark) outside.push([i, 'Escape']);
  }
  check('each card is in view, moves nothing and closes', outside.length === 0, outside);

  panel().scrollTop = 0;
  await frame();
  await press(marks()[0]!);
  const field = document.createElement('input');
  document.body.append(field);
  field.focus();
  const was = { top: panel().scrollTop, card: box(card()!).height };
  await push([sent('1', 'waiting', await on(PLAN, 'We wait twice as long', 'until the cap.'), 'Say it.', agent('question', LONG))]);
  check('an answer grows the open card and takes no focus', document.activeElement === field && panel().scrollTop === was.top
    && box(card()!).height > was.card && panel().scrollHeight === before.height && box(card()!).bottom <= box(panel()).bottom + 1,
  [document.activeElement?.nodeName, box(card()!).toJSON(), panel().scrollHeight - before.height]);
  field.remove();

  await comments();
  const picture = `<svg xmlns="http://www.w3.org/2000/svg" width="80" height="180"/>`;
  await show(PLAN.replace('A request', `![x](data:image/png;base64,${btoa(picture)}) New words above. A request`));
  check('marks follow text put in above them', Math.abs(box(marks()[1]!).top - lineTop('A wait is never')) <= 3, box(marks()[1]!).top - lineTop('A wait is never'));
  const image = document_().querySelector('img');
  if (image !== null) image.style.cssText = 'display: block; width: 80px; height: 180px';
  await frame();
  await frame();
  check('and a picture that comes late', image !== null && Math.abs(box(marks()[1]!).top - lineTop('A wait is never')) <= 3, [image, box(marks()[1]!).top - lineTop('A wait is never')]);

  // A document that gets much shorter keeps nothing of the marks' or the card's height.
  await press(marks().at(-1)!);
  await show('# Short\n\nOne line about people who run it.');
  check('a shorter document is as short as it is', panel().scrollHeight === panel().clientHeight, [panel().scrollHeight, panel().clientHeight]);
  height = 220;
  await show('One line.');
  await push([sent('1', 'waiting', await on('One line.', 'One line.'), LONG, agent('question', LONG))]);
  const small = { page: panel().scrollHeight, view: panel().clientHeight };
  await press(marks()[0]!);
  check('a card in a one-line note stays inside it', inView(card()!) && panel().scrollHeight === small.page, [box(card()!).toJSON(), box(panel()).toJSON(), small]);
  key('Escape');

  height = 420;
  await push([]);
  await show(PLAN);
  panel().scrollTop = 0;
  await select('We wait twice', 'A wait is never');
  const add = all('.panel-comments-add')[0];
  check('the button is under the end of a selection over several blocks', add !== undefined && Math.abs(box(add).top - lineTop('A wait is never') - 25) < 8,
    add && box(add).top - lineTop('A wait is never'));
  if (add !== undefined) await press(add);
  await wait(50);
  check('the box has the focus and the passage its tint', document.activeElement?.getAttribute('data-testid') === 'thread-text'
    && CSS.highlights.get('combine-comment-picked')?.size === 1 && all('.panel-comments-add').length === 0,
  [document.activeElement?.nodeName, CSS.highlights.get('combine-comment-picked')?.size, all('.panel-comments-add').length]);
  key('Escape');
  await frame();
  await find('ten tries');
  await press(all('.view-panel-find-comment')[0]!);
  await wait(50);
  check('the find bar comments on its match', all('.request-words')[0]?.textContent?.includes('ten tries') === true && document.activeElement?.nodeName === 'TEXTAREA', all('.request-words')[0]?.textContent);
  key('Escape');
  await frame();
  await wait(50);
  check('Escape gives the focus back to the find bar', document.activeElement === all('.view-panel-find-bar input')[0], document.activeElement?.className);
  key('Escape');

  // A wide table scrolls the document sideways, and the marks stay in view.
  const row = (cell: string) => `|${`${cell}|`.repeat(60)}\n`;
  const wide = `${row('head')}${row('-')}${row('cell')}\nEnd.`;
  await show(wide);
  await push([sent('1', 'working', await on(wide, 'End.'), 'Why?')]);
  const sideways = panel().scrollWidth;
  panel().scrollLeft = 300;
  await wait(50);
  await frame();
  const inset = box(panel()).right - box(marks()[0]!).right;
  check('marks stay at the edge of a document scrolled sideways', panel().scrollLeft === 300 && Math.abs(inset - 16) <= 1 && panel().scrollWidth === sideways,
    [inset, panel().scrollLeft, panel().scrollWidth - sideways]);
  await press(marks()[0]!);
  check('and so does a card', box(card()!).right <= box(marks()[0]!).left && box(card()!).left >= box(panel()).left, box(card()!).toJSON());
  key('Escape');

  // A diagram, which scrolls in both directions.
  height = 300;
  await push([]);
  await show(FLOW, 'mermaid');
  panel().scrollTo(0, 0);
  await frame();
  const plain = { height: panel().scrollHeight, width: panel().scrollWidth };
  await onParts();
  const over = (outlined: Element, of: Element) => (['left', 'top', 'right', 'bottom'] as const).every((side) => Math.abs(box(outlined)[side] - box(of)[side]) <= 5);
  const drawnPart = (id: string) => panel().querySelector(`.pele-node[data-id="${id}"], .pele-cluster[data-id="${id}"]`)!;
  check('open comments outline their parts', outlines('comment').length === 2 && ['B', 'S'].every((id) => outlines('comment').some((each) => over(each, drawnPart(id)))),
    [outlines('comment').map((each) => box(each).toJSON()), ['B', 'S'].map((id) => box(drawnPart(id)).toJSON())]);
  check('and change no size', panel().scrollHeight === plain.height && panel().scrollWidth === plain.width, [plain, panel().scrollHeight, panel().scrollWidth]);
  check('three marks', marks().length === 3, marks().length);
  await press(drawnPart('E').querySelector('text')!);
  const button = all('.panel-comments-add')[0];
  check('a click on a part has the button in the view', button !== undefined && inView(button) && outlines('picked').some((each) => over(each, drawnPart('E'))), button && box(button).toJSON());
  if (button !== undefined) await press(button);
  await wait(50);
  check('and the box opens on it', document.activeElement?.nodeName === 'TEXTAREA' && outlines('picked').some((each) => over(each, drawnPart('E'))), document.activeElement?.nodeName);
  key('Escape');
  await frame();

  // As large as a file may be, with 50 comments.
  const big = Array.from({ length: 6_000 }, (_, i) => `Paragraph ${i}. ${'Lorem ipsum dolor sit amet, consectetur adipiscing elit. '.repeat(3)}`).join('\n\n');
  await push([]);
  await show(big);
  const anchors = await Promise.all(Array.from({ length: 50 }, (_, i) => on(big, `Paragraph ${i * 117}.`)));
  let started = performance.now();
  await push(anchors.map((anchor, i) => sent(String(i + 1), 'working', anchor, 'Why?')));
  const first = Math.round(performance.now() - started);
  started = performance.now();
  await push(anchors.map((anchor, i) => sent(String(i + 1), i === 0 ? 'done' : 'working', anchor, 'Why?')));
  checks['50 comments in 1 MB, ms to the frame: the first time, and a push'] = [first, Math.round(performance.now() - started), big.length, marks().length];
  check('each has its mark', marks().length === 50, marks().length);
}

document.body.style.margin = '0';
if (QUERY.has('light')) {
  applyLookToRoot(document.documentElement, resolveLook({
    settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
  }));
}
if (QUERY.has('live')) {
  // For real mouse and wheel events, which only a program outside the page can send.
  document.getElementById('result')!.style.display = 'none';
  Object.assign(window, { live: {
    PLAN, LONG, FLOW, NOTE, ORDER, WIDE, BROKEN, HIGH, MANY, onParts, select, frame, wait, all, revision: () => revision, on, push, sent, draft, agent, comments, find, show, marks, card, panel,
    /** Another tab, and back. */
    async tabs() {
      away = true;
      draw();
      await wait(60);
      away = false;
      draw();
      while (panel()?.dataset.shownRevision !== String(revision)) await wait(5);
      await wait(400);
    },
    async set(next: number) { height = next; draw(); await frame(); },
    /** The middle of the first or the last character of some drawn text. */
    at(words: string, end = false): string {
      const drawing = new MarkdownDrawing(panel().querySelector('.combine-markdown')!, [], null, '');
      const from = drawing.text.plain.indexOf(words) + (end ? words.length - 1 : 0);
      const { left, width, top, height: high } = box(rangeOf(drawing.text, from, from + 1));
      return `${left + width / 2},${top + high / 2}`;
    },
    /** What the open box is on, and where a comment on that is now. */
    boxOn: () => store.entry(SPACE, 'p').comment?.anchor ?? null,
    place: (anchor: PassageAnchor | PartAnchor) => JSON.stringify(store.place(SPACE, 'p', anchor)),
    goTo(anchor: PassageAnchor | PartAnchor) { store.goTo(SPACE, 'p', anchor); },
    /** The middle of the label of a part, in a document's `nth` diagram. */
    part(id: string, nth = 0): string {
      const { left, width, top, height: high } = box((all('.combine-mermaid')[nth] ?? panel()).querySelector(`[data-id="${id}"] text`)!);
      return `${left + width / 2},${top + high / 2}`;
    },
  } });
  void show(PLAN).then(() => { document.body.dataset.ready = 'true'; });
} else if (scene === null) {
  run().catch((cause: unknown) => errors.push(String(cause instanceof Error ? cause.stack : cause)))
    .finally(() => { document.getElementById('result')!.textContent = JSON.stringify({ checks, errors }, null, 1); });
} else void picture(scene).then(() => { document.body.dataset.ready = 'true'; });
