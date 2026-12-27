import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import diffKind from '../../../../crates/combined/src/core/kinds/diff.json';
import pullKind from '../../../../crates/combined/src/core/kinds/pr-detail.json';
import type { PanelPort, PromptPort } from '../../src/ipc/port';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import type { DiffSubject, PanelDraft, PanelThread, PassageAnchor, ThreadSpace } from '../../src/model/panelThreads';
import type { DetailView, PanelResultContent, ResultAnnouncement } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import type { PageAttempts } from '../../src/panels/laterPages';
import { AskButton, RequestThread } from '../../src/panels/RequestThread';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { DetailModal } from '../../src/shell/DetailModal';
import { DetailCommentStore } from '../../src/shell/useDetailComments';
import { type ShellThreads, ThreadStore } from '../../src/shell/usePanelThreads';
import { changesAnnouncement, changesSummary } from '../support/localChanges';

const QUERY = new URLSearchParams(location.search);
const HOST = 'h' as HostId;
const SPACE = { hostId: HOST, path: '/s' };
const T8 = 'hc:t8' as TermId;
const AGENT = { terminal: T8, app: 'codex' };
const LINK = 'https://git.example/bakery/round/pull/12';
const AT = '2026-01-02T09:30:00Z';
const HASHES = ['ab', 'cd'].map((pair) => pair.repeat(32));
const TYPES = ['combine/pull_request_detail@1', 'combine/diff@1'];
const SUBJECT: DiffSubject = { id: '0123456789abcdef', label: 'bakery/round#12' };
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
const frame = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done, 0)));

const SAME = 'The van leaves at six, and later orders wait for the next one.';
const remark = (n: number) => `Remark ${n} on the round. It is long enough to take more than one line in a panel that shares the window with a terminal.\n\nAnd its second paragraph ${n}.`;
type Said = [id: string, author: string, body: string];
const said = (count: number): Said[] => Array.from({ length: count }, (_, i): Said => [`c${i}`, i % 2 === 0 ? 'ann' : 'bo', i === 1 || i === 2 ? SAME : remark(i)]);
const pull = (body: string, comments: Said[], over: JsonObject = {}): JsonObject => ({
  pull_request: { number: 12, title: 'Pack the orders of the evening', url: LINK, state: 'Open', author: 'ann', updated_at: AT, head: 'evening', base: 'main' },
  body_markdown: body,
  reviews: [{ url: `${LINK}#review-1`, author: 'cy', state: 'Commented', submitted_at: AT, body_markdown: 'The shelf is **checked** twice now.' }],
  comments: comments.map(([id, author, text]) => ({ id, url: `${LINK}#c-${id}`, author, created_at: AT, body_markdown: text })),
  ...over,
}) as unknown as JsonObject;
const BODY = 'An order is packed the same day when the loaf is on the shelf.\n\n- The dough takes a day.\n- The oven takes forty loaves.\n\n```ts\nconst ready = shelf.has(order.loaf);\nif (!ready) await bake(order);\n```';
const PATCH = ['index a1a1a1a..b1b1b1b 100644', '@@ -1,12 +1,12 @@', ...Array.from({ length: 12 }, (_, i) => ` line ${i + 1}`), ''].join('\n');

let record: JsonObject | null = null;
let subject = SUBJECT;
let result = 0;
const contentOf = (space: string, panel: string, resultId: DecimalU64, at: number): PanelResultContent => ({
  space, panel, resultId, descriptorHash: 'h', kindHash: HASHES[at]!, descriptor: parseDescriptor({ record_type: TYPES[at] })!,
  result: parseResult({ records: at === 1 ? [{ path: 'src/round.ts', patch: PATCH }] : record === null ? [] : [record] })!,
  appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
} as unknown as PanelResultContent);
const port = {
  fetchResult: async (_host: HostId, space: string, panel: string, resultId: DecimalU64) => contentOf(space, panel, resultId, panel.endsWith('/1') ? 1 : 0),
  fetchKind: async (_host: HostId, hash: string) => (hash === HASHES[1] ? diffKind : pullKind) as unknown as JsonObject,
  reportRender: async () => true,
  savePanelDraft: async () => ({ id: '99' as DecimalU64, differs: false }),
  actOnPanelThread: async () => {},
} as unknown as PanelPort;
const offered: ThreadSpace = {
  terminals: [{ id: T8, state: 'running', agent: { state: 'working', word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64 } }],
  agents: [{ id: T8, name: 'codex' }],
  session: { connectionNumber: '1' as DecimalU64, instance: 'core' }, instance: 'core', lastAgent: T8,
};
const store = new ThreadStore(port);
const threads: ShellThreads = { store, space: () => offered };
const messages: string[] = [];
const popup = new DetailCommentStore({ sendPrompt: async (_host: HostId, _terminal: TermId, text: string) => { messages.push(text); return 'sent'; } } as unknown as PromptPort);

const announcement = (at = 0): ResultAnnouncement => {
  const { changes: _changes, ...rest } = changesAnnouncement(String(result * 10 + at));
  return { ...rest, recordType: TYPES[at]!, records: at === 0 && record === null ? 0 : 1, subject };
};
const plugin = (at: number) => ({
  reference: 'git@1/pr', kind: { id: at === 0 ? 'combine/pr-detail' : 'combine/diff', hash: HASHES[at]! }, refresh: { policy: 'manual' as const, intervalSecs: null },
  manifestHash: 'm', announcement: announcement(at),
});
const root = createRoot(document.getElementById('root')!);
let views: DetailView[] = [];

function draw(): void {
  if (QUERY.has('popup')) {
    views = [0, 1].map((at) => ({ panel: `@detail/1/${at}`, title: at === 0 ? 'Detail' : 'Diff', error: null, state: 'validated', plugin: plugin(at) } as DetailView));
    flushSync(() => root.render(<DetailModal scope={{ hostId: HOST, space: '/s', nativeSession: '1' as DecimalU64 }} views={views} port={port} claim={() => true}
      onClose={() => { document.body.dataset['closed'] = 'yes'; }} comments={{ store: popup, space: () => offered }} />));
    return;
  }
  const summary = { ...changesSummary(announcement(), { id: 'p', title: 'Order 12' }), plugin: plugin(0) };
  const attempts = { canAuto: () => false, startAuto: () => false, startButton: () => true, isLive: () => true, currentFirstPage: () => summary.plugin.announcement } as unknown as PageAttempts;
  flushSync(() => root.render(
    <div className="tile" data-tile-id="t" aria-current="true" style={{ height: '100vh', boxSizing: 'border-box', width: '100%' }}>
      <div className="tile-bar"><div role="tablist"><button type="button" role="tab" aria-selected>Order 12</button></div>
        <AskButton threads={threads} space={SPACE} panel="p" /></div>
      <div className="tile-body">
        <DataPanel hostId={HOST} space="/s" panelId="p" focused session={1} nativeSession={'1' as DecimalU64} connected port={port} threads={threads}
          pageAttempts={attempts} storedView={null} entry={{ kind: 'listed', summary }} />
      </div>
      <RequestThread threads={threads} space={SPACE} panel="p" title="Order 12" offline={null} sendHint="⌘↵ to send" />
    </div>,
  ));
}

const all = (selector: string) => [...document.querySelectorAll<HTMLElement>(selector)];
async function show(next: JsonObject | null, of: DiffSubject = SUBJECT): Promise<void> {
  [record, subject] = [next, of];
  result += 1;
  draw();
  for (let i = 0; i < 400; i += 1) {
    await wait(5);
    const drawn = all('[data-testid="kind-result-view"]');
    if (drawn.length === 1 && /drawn|empty/.test(drawn[0]!.dataset['viewPhase'] ?? '')) break;
  }
  await frame();
  await wait(60);
}

/** The text nodes that are drawn, in order. */
function nodes(): Text[] {
  const walker = document.createTreeWalker(document.getElementById('root')!.ownerDocument.body, NodeFilter.SHOW_TEXT);
  const found: Text[] = [];
  while (walker.nextNode() !== null) if (walker.currentNode.parentElement?.closest('[data-testid="kind-result-view"]') != null) found.push(walker.currentNode as Text);
  return found;
}
const live = {
  all, wait, frame, show, pull, said, SAME, BODY, SUBJECT, store, popup, messages,
  /** Where the nth words start, or end, in the window. */
  at(words: string, end = false, nth = 0): string {
    const node = nodes().filter((each) => each.data.includes(words))[nth];
    if (node === undefined) return 'none';
    const range = document.createRange();
    const start = node.data.indexOf(words);
    range.setStart(node, start);
    range.setEnd(node, start + words.length);
    const box = [...range.getClientRects()].at(end ? -1 : 0)!;
    return `${end ? box.right : box.left},${box.top + box.height / 2}`;
  },
  /** The same, once the words are in sight. */
  async see(words: string, end = false): Promise<string> {
    const node = nodes().find((each) => each.data.includes(words))?.parentElement;
    if (node == null) return 'none';
    const box = node.getBoundingClientRect();
    const around = [live.scroller(), node.closest<HTMLElement>('[data-view-rows]')].flatMap((each) => (each === null ? [] : [each.getBoundingClientRect()]));
    if (around.some(({ top, bottom }) => box.top < top || box.bottom > bottom)) {
      node.scrollIntoView({ block: 'center' });
      await frame();
      await wait(150);
    }
    return live.at(words, end);
  },
  scroller: () => document.querySelector<HTMLElement>(QUERY.has('popup') ? '.detail-modal-body:not([hidden])' : '.data-panel')!,
  lists: () => all('[data-view-rows]'),
  marks: () => all('.panel-comments-mark'),
  tinted: () => [...CSS.highlights.get('combine-comment') ?? []].map(String),
  anchor: () => store.entry(SPACE, 'p').comment?.anchor as PassageAnchor | undefined,
  draft: (id: string, anchor: PassageAnchor, text = 'Why?'): PanelDraft => ({ id: id as DecimalU64, text, anchor, createdMs: 1, updatedMs: 1 }),
  async push(...drafts: PanelDraft[]) {
    const thread: PanelThread = { agent: AGENT, hold: null, otherApp: null, requests: [], drafts };
    store.receive({ kind: 'thread', hostId: HOST, nativeSession: '1' as DecimalU64, space: '/s', panel: 'p', thread });
    await frame();
  },
};
Object.assign(window, { live });
document.body.style.margin = '0';
if (QUERY.has('light')) {
  applyLookToRoot(document.documentElement, resolveLook({
    settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
  }));
}
await document.fonts.ready;
await show(pull(BODY, said(30)));
document.body.dataset['ready'] = 'true';
