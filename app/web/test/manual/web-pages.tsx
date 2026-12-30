/**
 * Web pages in the whole app, in a real layout engine (#458). A striped box stands for a page's native
 * view: over the document, or under it while Combine draws over the tile, as the app orders them.
 * `web-pages.html` checks what jsdom can't show: that a page under the document is seen whole through
 * its hole, with no background between, and that `isCovered` says "under" exactly when the browser's
 * hit test finds something over the hole. `?scene=` and a name in `SCENES` draws one state to look at,
 * with `&light`. All pages are made up.
 */
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import { defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { LayoutNode } from '../../src/model/layout';
import { resolveLook } from '../../src/model/look';
import type { PageSummary, PanelSummary } from '../../src/model/panels';
import { ACTIVE_TERMINAL_TAB, WEB_TAB } from '../../src/model/terminalTabs';
import type { OpenedPage, PageEvent, PagePlace } from '../../src/model/webPage';
import { isCovered, lyingOver } from '../../src/panels/webCover';
import { App } from '../../src/shell/App';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot, oneTab } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';
import { HOST_A, agent, space, terminal } from '../support/snapshots';
import { trackerHost } from '../support/trackerItems';
import { atWidths, headFaults, lowFaults } from './headFits';

const QUERY = new URLSearchParams(location.search);
const HERE = '/src/widgets';
const n = (value: number) => String(value) as never;
const claude = terminal('term-2', 'Claude', 'claude', 'running', agent('idle'));

const panel = (id: string, title: string, page: Partial<PageSummary> = {}): PanelSummary => ({
  id, title, renderer: 'web', revision: n(1), state: 'validated', error: null, createdBy: { type: 'agent', slot: 'claude' }, lifetime: 'persistent', plugin: null,
  page: { version: 'v1', hosts: ['api.example.com', 'cdn.example.com'], files: n(4), bytes: n(48_200), madeHere: true, ask: null, newHosts: [], changed: [], changedMore: n(0), problem: null, ...page },
});
const LOADED: PageEvent[] = [{ type: 'loading', version: 'v1' }, { type: 'loaded', version: 'v1' }];
const BOARD = panel('board', 'Release board');
const say = (level: 'log' | 'warn' | 'error' | 'refused', text: string): PageEvent => ({ type: 'console', line: { level, text, source: null, line: null } });

const SCENES: Record<string, { panels: PanelSummary[]; events: PageEvent[]; closed?: boolean }> = {
  loaded: { panels: [BOARD, panel('usage', 'Usage'), panel('old', 'Old report', { madeHere: false, ask: 'found' })], events: LOADED, closed: true },
  found: { panels: [panel('board', 'Release board', { madeHere: false, ask: 'found', hosts: ['*'], newHosts: ['*'] })], events: [{ type: 'not_allowed' }] },
  sites: {
    panels: [panel('board', 'Release board', { ask: 'sites', newHosts: ['cdn.example.com'], changed: ['app.js', 'index.html'], changedMore: n(2) })],
    events: [{ type: 'not_allowed' }],
  },
  revoked: { panels: [panel('board', 'Release board', { ask: 'revoked', hosts: [] })], events: [{ type: 'not_allowed' }] },
  loading: { panels: [BOARD], events: LOADED.slice(0, 1) },
  system: { panels: [BOARD], events: [{ type: 'failed', problem: { type: 'not_supported', why: { type: 'system', needs: 14, has: 13 } } }] },
  problem: { panels: [BOARD], events: [{ type: 'failed', problem: { type: 'page', text: 'index.html is missing' } }] },
  crashed: { panels: [BOARD], events: [...LOADED, { type: 'crashed' }, ...LOADED, { type: 'crashed' }] },
  busy: {
    panels: [panel('board', 'Release board with a title that is much too long for a narrow tile', { hosts: ['*'] })],
    events: [...LOADED, { type: 'hangs', hangs: true }, { type: 'newer', version: 'v2' }, { type: 'link', address: `https://docs.example.com/${'long-path/'.repeat(12)}` },
      say('log', 'ready'), say('refused', 'Refused: fetch of https://other.example/ (not one of its sites)'), say('error', 'TypeError: undefined is not a function')],
  },
  unsandboxed: { panels: [panel('board', 'Release board', { hosts: ['releases.example.com'] })], events: [LOADED[0]!, { type: 'loaded', version: 'v1', unsandboxed: true }] },
  broken: { panels: [panel('board', 'Release board', { problem: 'page/index.html is missing' })], events: LOADED },
  agent: { panels: [BOARD], events: [...LOADED, { type: 'driven', agent: 'builder · fix the release board' }] },
  empty: { panels: [], events: [] },
};

/** The page's native view as the window orders it. */
class StripedPort extends MemoryWebPagePort {
  readonly views = new Map<string, HTMLElement>();
  constructor(private readonly events: PageEvent[]) { super(); }
  private place_(name: string, { x, y, width, height, under }: PagePlace): void {
    let view = this.views.get(name);
    if (view === undefined) {
      view = document.createElement('div');
      view.className = 'native';
      view.hidden = true;
      view.innerHTML = '<h1>The page itself</h1>';
      this.views.set(name, view);
      document.documentElement.append(view);
    }
    view.style.cssText = `position:fixed;box-sizing:border-box;overflow:hidden;pointer-events:none;left:${x}px;top:${y}px;width:${width}px;height:${height}px;`
      + `z-index:${under ? -2 : 5000};color:#123;border:3px solid #c00;background:repeating-linear-gradient(45deg,#fff 0 14px,#d8ecff 14px 28px)`;
  }
  override async open(page: OpenedPage, place: PagePlace): Promise<void> {
    await super.open(page, place);
    this.place_(page.panel, place);
    setTimeout(() => { for (const event of this.events) this.say(page.panel, event, page.opened); }, 20);
  }
  override async place(page: OpenedPage, place: PagePlace): Promise<void> { await super.place(page, place); this.place_(page.panel, place); }
  override async show(page: OpenedPage, visible: boolean): Promise<void> { await super.show(page, visible); this.views.get(page.panel)!.hidden = !visible; }
}

const { panels, events, closed } = SCENES[QUERY.get('scene') ?? 'loaded']!;
const tile = (id: string, ...ids: string[]): LayoutNode => ({ type: 'tile', id, panels: ids, active: ids[0] ?? null });
const tree: LayoutNode = { type: 'split', dir: 'h', ratio: 0.35, a: tile('t1', ACTIVE_TERMINAL_TAB), b: tile('t2', WEB_TAB) };
const layout = new MemoryLayoutPort();
const lists = new MemoryPanelPort();
let first = true;
layout.onWatch = (host, path, request) => setTimeout(() => {
  layout.push(host, { ...defaultLayoutSnapshot(path), tabs: oneTab(tree) }, request);
  lists.emit({ kind: 'list', nativeSession: n(1), hostId: host, request: first ? request : null,
    list: { space: HERE, panels, closedPanels: closed === true ? [{ id: 'done', title: 'Retired board', renderer: 'web' }] : [], skipped: [], error: null } });
  first = false;
}, 10);
const web = new StripedPort(events);
// What the app was asked, for a script that presses in a real browser.
Object.assign(window, { asked: { web, panels: lists } });
if (QUERY.has('light')) applyLookToRoot(document.documentElement, resolveLook({
  settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
}));
// The built page runs this before its stylesheets are there, and without them no tile has a size.
await Promise.all([...document.querySelectorAll<HTMLLinkElement>('link[rel="stylesheet"]')].map((link) =>
  link.sheet !== null || new Promise((done) => { link.addEventListener('load', done); link.addEventListener('error', done); })));
createRoot(document.getElementById('root')!).render(
  <App
    port={new MemoryHostsPort({ revision: '1' as never, config: { path: '/cfg/hosts.json', error: null }, hosts: [trackerHost([], { spaces: [space(HOST_A, HERE, [claude])] })] })}
    clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, {
      ...defaultClientState(), lastSpace: { spaceId: HERE, selectedAtMs: n(5) },
      spaces: { [HERE]: { ...emptySpaceState(HERE), focusedTile: 't2', activeTerminal: claude.id } },
    }]]))}
    layoutPort={layout} terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory}
    terminalActionPort={new MemoryTerminalActionPort()} openUrlPort={new MemoryOpenUrlPort()} panelPort={lists} webPagePort={web}
  />,
);

const wait = (ms = 80) => new Promise<void>((done) => { setTimeout(done, ms); });
const hole = () => document.querySelector<HTMLElement>('.web-hole')!;
const press = (label: string) => document.querySelector<HTMLElement>(`button[aria-label="${label}"]`)!;
const key = (name: string, over: KeyboardEventInit = {}) =>
  (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...over }));

async function checks(): Promise<void> {
  const results: { name: string; pass: boolean; measured: unknown }[] = [];
  const add = (name: string, pass: boolean, measured: unknown) => results.push({ name, pass, measured });
  await wait(800);
  const under = () => web.views.get('board')!.style.zIndex === '-2';
  const name = (node: Element) => `${node.tagName.toLowerCase()}.${node.className.toString().split(' ')[0]}`;

  /** What paints between the page and the reader while nothing lies over the tile. */
  const painting: string[] = [];
  for (let at: Element | null = hole(); at !== null; at = at.parentElement) {
    if (getComputedStyle(at).backgroundColor !== 'rgba(0, 0, 0, 0)') painting.push(name(at));
  }
  add('no parent of the hole paints a background', painting.length === 0, painting);
  // A size that changes without a change of the document is told in the next frame, which a headless
  // browser may draw late.
  const native = () => web.views.get('board')!.getBoundingClientRect();
  const rect = () => hole().getBoundingClientRect();
  const placed = () => JSON.stringify(native()) === JSON.stringify(rect());
  let waited = 0;
  for (; !placed() && waited < 2000; waited += 50) await wait(50);
  add('the page is where the hole is', placed() && !web.views.get('board')!.hidden, [native(), rect(), waited]);

  const compare = (what: string, expected: boolean) => {
    const over = lyingOver(hole()).map(name);
    const said = isCovered(hole(), hole().getBoundingClientRect());
    add(`${what}: the list and the hit test agree`, (over.length > 0) === said && said === expected && under() === expected, { over: [...new Set(over)], said, under: under() });
  };
  compare('nothing open', false);
  press('Page actions').click(); await wait(); compare('the page menu', true);
  key('Escape'); await wait(); compare('the page menu closed', false);
  press('Reopen a closed page').click(); await wait(); compare('the closed pages', true);
  key('Escape'); await wait();
  key('k', { metaKey: true, ctrlKey: !navigator.platform.startsWith('Mac') }); await wait(); compare('the palette', true);
  key('Escape'); await wait(); compare('the palette closed', false);
  document.querySelector<HTMLElement>('[data-tile-id="t2"] .tile-add')!.click(); await wait(); compare('the tile chooser', true);
  key('Escape'); await wait();
  key(',', { metaKey: true }); await wait(); compare('the settings', true);
  key('Escape'); await wait(); compare('the settings closed', false);
  press('Close page Release board').click(); await wait(); compare('the close question', true);
  [...document.querySelectorAll<HTMLElement>('[role="alertdialog"] button')].find((one) => one.textContent === 'Cancel')!.click();
  await wait(); compare('the question answered', false);
  const divider = document.querySelector<HTMLElement>('.split-divider')!;
  divider.setAttribute('data-dragging', 'true'); await wait();
  add('a dragged divider puts the page under', under(), under());
  divider.removeAttribute('data-dragging'); await wait(); compare('the drag ended', false);
  // With a long site and no sandbox, where the line holds the most, and with the sandbox.
  const t2 = document.querySelector<HTMLElement>('[data-tile-id="t2"]')!;
  const sizes = async () => {
    const found: string[] = [];
    await atWidths(t2, (width) => { const { x, y, width: w, height } = rect(); found.push(`${width}: ${x} ${y} ${w} ${height}`); });
    return found;
  };
  const used = () => document.querySelector('.web-by[data-agent="true"]') !== null;
  for (const unsandboxed of [true, false]) {
    lists.emit({ kind: 'list', nativeSession: n(1), hostId: HOST_A, request: null, list: {
      space: HERE, panels: [panel('board', 'Release board', { hosts: unsandboxed ? ['releases.example.com'] : [] })], closedPanels: [], skipped: [], error: null,
    } });
    web.say('board', { type: 'loaded', version: 'v1', ...(unsandboxed ? { unsandboxed: true } : {}) });
    await wait();
    const before = await sizes();
    web.say('board', { type: 'driven', agent: 'builder · fix the release board' });
    await wait();
    const during = used() ? await sizes() : [];
    web.say('board', { type: 'driven', agent: null });
    // The agent's line stays a while after its last step.
    await wait(1700);
    const after = used() ? [] : await sizes();
    const moved = before.filter((one, at) => one !== during[at] || one !== after[at]);
    add(`the page keeps its size as an agent starts and stops, ${unsandboxed ? 'without' : 'with'} sandbox`, before.length === 25 && moved.length === 0, moved);
  }
  for (const [state, event] of [['loaded', LOADED[1]!], ['without sandbox', { type: 'loaded', version: 'v1', unsandboxed: true }],
    ['under an agent', { type: 'driven', agent: 'builder · fix the release board' }]] as const) {
    web.say('board', event);
    await wait();
    const faults = await headFaults(t2);
    add(`all of the page's line is in reach at every width: ${state}`, faults.length === 0, faults);
    // The lowest tile a split allows. At 160 px the tile's own bar has three rows, and with the tabs
    // of the pages it alone is higher than that.
    const low = [...await lowFaults(t2, 300, 120), ...await lowFaults(t2, 160, 180)];
    add(`the page's menu and Stop are in reach in a low tile: ${state}`, low.length === 0, low);
  }
  const pass = results.every((one) => one.pass);
  const out = document.getElementById('result')!;
  out.style.cssText = 'position:fixed;inset:0;z-index:9999;overflow:auto;background:#fff;color:#000;margin:0';
  out.textContent = `${pass ? 'PASS' : 'FAIL'}\n${JSON.stringify(results, null, 1)}`;
}

if (QUERY.has('scene')) {
  document.getElementById('result')!.hidden = true;
  const act = QUERY.get('press');
  // `?changed` has another version come under the approval card.
  if (QUERY.has('changed')) {
    setTimeout(() => lists.emit({ kind: 'list', nativeSession: n(1), hostId: HOST_A, request: null, list: {
      space: HERE, panels: panels.map((one) => ({ ...one, page: { ...one.page!, version: 'v2', changed: ['app.js'] } })), closedPanels: [], skipped: [], error: null,
    } }), 3000);
  }
  if (act !== null) setTimeout(() => (act === 'palette' ? key('k', { metaKey: true }) : press(act).click()), 500);
} else void checks();
