/** Web pages in the whole app (#458): the Web tab, a page in a tab of its own, and what ends one. */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode } from '../../src/model/layout';
import type { PanelSummary } from '../../src/model/panels';
import { ACTIVE_TERMINAL_TAB, WEB_TAB } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { filesUnder, read, srcRoot } from '../support/css';
import { MemoryAppUrlPort } from '../support/memoryAppUrlPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryPluginManagementPort } from '../support/memoryPluginManagementPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { DEFAULT_LOOK } from '../../src/model/look';
import { pageTheme } from '../../src/model/pageTheme';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';
import { HOST_A, agent, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';
import { trackerHost } from '../support/trackerItems';

const HERE = '/src/alpha';
const CLAUDE = terminal('term-2', 'claude', 'claude', 'running', agent('idle'));
const n = (value: number): DecimalU64 => String(value) as DecimalU64;
const page = (id: string): PanelSummary => ({
  id, title: `Page ${id}`, renderer: 'web', revision: n(1), state: 'validated', error: null, createdBy: { type: 'agent', slot: null },
  lifetime: 'persistent', plugin: null,
  page: { version: 'v1', hosts: [], files: n(1), bytes: n(10), madeHere: true, ask: null, newHosts: [], changed: [], changedMore: n(0), problem: null },
});
const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });

async function mount(root: LayoutNode, panels: PanelSummary[] = [page('a'), page('b')], webPagePort: MemoryWebPagePort | null = new MemoryWebPagePort(), appUrlPort?: MemoryAppUrlPort) {
  const layoutPort = new MemoryLayoutPort();
  const panelPort = new MemoryPanelPort();
  const plugins = new MemoryPluginManagementPort();
  const state: ClientState = {
    ...defaultClientState(),
    lastSpace: { spaceId: HERE, selectedAtMs: n(5) },
    spaces: { [HERE]: { ...emptySpaceState(HERE), focusedTile: 't1', activeTerminal: CLAUDE.id } },
  };
  const hosts = new MemoryHostsPort(snapshot([trackerHost([], { spaces: [space(HOST_A, HERE, [CLAUDE])] })]));
  render(
    <App
      port={hosts}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
      terminalActionPort={new MemoryTerminalActionPort()}
      openUrlPort={new MemoryOpenUrlPort()}
      panelPort={panelPort}
      pluginManagementPort={plugins}
      {...(webPagePort === null ? {} : { webPagePort })}
      {...(appUrlPort === undefined ? {} : { appUrlPort })}
      newTileId={() => 't-new'}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  let revision = 0;
  const lay = async (next: LayoutNode) => {
    revision += 1;
    act(() => layoutPort.push(HOST_A, { space: HERE, layoutRevision: n(revision), tabs: oneTab(next), readOnly: false, error: null, dropped: null }, null));
    await act(async () => {});
  };
  let request: DecimalU64 | null = '1' as DecimalU64;
  const list = async (next: PanelSummary[]) => {
    act(() => panelPort.emit({ kind: 'list', nativeSession: n(1), hostId: HOST_A, request,
      list: { space: HERE, panels: next, closedPanels: [], skipped: [], error: null } }));
    request = null;
    await act(async () => {});
  };
  await lay(root);
  await list(panels);
  const ops = () => layoutPort.calls.flatMap((call) => (call.kind === 'mutate' ? call.ops : []));
  return { hosts, lay, list, ops, port: webPagePort, panelPort, plugins };
}

const tileOf = (id: string) => document.querySelector<HTMLElement>(`[data-tile-id="${id}"]`)!;
const strip = () => screen.getByRole('tablist', { name: 'Web pages' });
const click = async (element: Element, detail = 1) => {
  fireEvent.click(element, { detail });
  await act(async () => {});
};

beforeEach(() => installTerminalDom());
afterEach(() => { cleanup(); document.body.innerHTML = ''; });

it('adds the Web tab from the chooser and from the palette', async () => {
  const { ops, lay } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [])));
  await click(within(tileOf('t2')).getByRole('button', { name: 'Add panel' }));
  await click(document.querySelector('[data-chooser-option="web"]')!);
  expect(ops()).toEqual([{ op: 'add_panel', panel: WEB_TAB, tile: 't2' }]);
  await lay(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [WEB_TAB])));
  expect(within(strip()).getAllByRole('tab').map((tab) => tab.textContent)).toEqual(['Page a', 'Page b']);
  await click(tileOf('t1').querySelector('.tile-body')!);
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  await screen.findByRole('listbox');
  expect(document.querySelector('[data-palette-entry="show-web"]')?.textContent).toContain('Show the web pages here');
});

it('chooses a page in the strip, and asks before it closes one', async () => {
  const { port, list } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [WEB_TAB])));
  expect(port!.of('open').map((call) => 'panel' in call && call.panel)).toEqual(['a']);
  await click(within(strip()).getAllByRole('tab')[1]!);
  expect(port!.last('open')).toMatchObject({ panel: 'b' });
  await click(screen.getByRole('button', { name: 'Close page Page b' }));
  expect(screen.getByRole('alertdialog').textContent).toContain('Close panel?');
  await click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel' }));
  expect(port!.of('drop')).toEqual([]);
  // Closed by anyone, its page ends, and the strip shows the first.
  await list([page('a')]);
  expect(port!.last('drop')).toMatchObject({ panel: 'b' });
  expect(within(strip()).getByRole('tab').textContent).toBe('Page a');
});

it('shows a page in a tab of its own, which has the page then, and presses focus that tile', async () => {
  const { port } = await mount(split(tile('t1', [WEB_TAB]), tile('t2', ['a'])));
  expect(port!.of('open')).toHaveLength(1);
  expect(within(tileOf('t1')).getByRole('button', { name: 'Show here' })).toBeTruthy();
  act(() => port!.say('a', { type: 'pressed' }));
  await act(async () => {});
  expect(document.querySelector('.tile[aria-current="true"]')?.getAttribute('data-tile-id')).toBe('t2');
});

const pluginPage = (change: Partial<PanelSummary> = {}): PanelSummary => ({
  ...page('items'), title: 'Work items', renderer: 'records',
  plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
  page: { ...page('items').page!, plugin: { withoutPages: 'layers' } }, ...change,
});

it("draws a plugin's page in its panel's own tab, for as long as the page may still be there", async () => {
  const { port, list } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [pluginPage()]);
  expect(port!.last('open')).toMatchObject({ panel: 'items' });
  // Its host started again and doesn't know the type yet, which ends nothing that is open.
  const { page: _, ...unresolved } = pluginPage({ state: 'validating' });
  await list([unresolved]);
  expect(port!.of('drop')).toEqual([]);
  expect(tileOf('t2').querySelector('.web-page')).not.toBeNull();
  await list([pluginPage()]);
  expect(port!.of('open')).toHaveLength(1);
  // The plugin is uninstalled.
  await list([{ ...unresolved, state: 'failed', error: { code: 'plugin_missing', message: 'gone', line: null, column: null, snippet: null } }]);
  expect(port!.last('drop')).toMatchObject({ panel: 'items' });
  expect(tileOf('t2').querySelector('.web-page')).toBeNull();
  expect(tileOf('t2').textContent).toContain('Plugin missing');
  await list([unresolved]);
  expect(tileOf('t2').querySelector('.web-page')).toBeNull();
});

it('makes the panel that stands in for a page in the same tile, in the normal way', async () => {
  const { port, panelPort } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [pluginPage()]);
  act(() => panelPort.emitSpacePlugins(HOST_A, {
    space: HERE, skipped: [], settings: { state: 'loaded', values: new Map(), reason: null },
    plugins: [{
      name: 'acme', major: 1, release: '1.0.0', scope: 'host', description: null, availability: 'available', message: null,
      types: [{ reference: 'acme@1/layers', panelType: 'layers', title: 'Layers', produces: 'table', params: [] }],
    }],
  }));
  act(() => port!.say('items', { type: 'failed', problem: { type: 'not_supported', why: { type: 'platform' } } }));
  await click(screen.getByRole('button', { name: 'Show "Layers" instead' }));
  expect(panelPort.creates).toMatchObject([{ space: HERE, plugin: 'acme@1/layers', params: {}, title: 'Layers', tile: 't2' }]);
  await act(async () => panelPort.creates[0]!.resolve('layers'));
  expect(screen.queryByRole('dialog', { name: 'Add a panel' })).toBeNull();
});

it("asks the panel's host for the run that failed again, and opens the review of its sources", async () => {
  const error = { code: 'exec', message: 'gh is not logged in', line: null, column: null, snippet: null };
  const failed = pluginPage({ state: 'failed', error });
  const plugin = { ...failed.plugin!, failedGeneration: n(4), sourceApproval: { name: 'acme', scope: { type: 'host' as const } } };
  const { port, panelPort, plugins } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{ ...failed, plugin }]);
  act(() => port!.say('items', { type: 'loaded', version: 'v1', hosts: [] }));
  await click(within(tileOf('t2')).getByRole('button', { name: 'Retry' }));
  expect(panelPort.refreshRequests).toMatchObject([{
    hostId: HOST_A, nativeSession: '1', space: HERE, panel: 'items', provenance: 'gesture', revision: '1', targetGeneration: '4',
  }]);
  await click(within(tileOf('t2')).getByRole('button', { name: 'Review sources' }));
  await waitFor(() => expect(plugins.ops()).toContain('preview'));
});

const SHOP_PANEL = 'app/http://localhost:3000/';

it('takes a panel called app:notes for a page and not for an app URL', async () => {
  const apps = new MemoryAppUrlPort();
  const { port, lay, list } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [WEB_TAB])), [page('app:notes')], new MemoryWebPagePort(), apps);
  expect(port!.last('open')).toMatchObject({ panel: 'app:notes' });
  // The app URLs' list and the end of their tab say nothing of it.
  act(() => apps.list(HOST_A, HERE, []));
  await lay(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['app:notes'])));
  expect(port!.of('drop')).toEqual([]);
  expect(port!.of('open')).toHaveLength(1);
  expect(apps.of('open')).toEqual([]);
  await list([]);
  expect(port!.last('drop')).toMatchObject({ panel: 'app:notes' });
});

it('keeps an app URL while its space has the Web tab, and ends it with that', async () => {
  const apps = new MemoryAppUrlPort();
  const { port, lay, list } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [WEB_TAB])), [page('a')], new MemoryWebPagePort(), apps);
  act(() => apps.list(HOST_A, HERE, [{ name: 'Shop', url: 'http://localhost:3000/', ports: [], allowed: true }]));
  await act(async () => {});
  const panel = 'app/http://localhost:3000/';
  await click(within(strip()).getByRole('tab', { name: 'Shop' }));
  expect(apps.of('open')).toHaveLength(1);
  // The panels' list doesn't know it, and another tab in front of it only hides it.
  await list([page('a')]);
  await lay(split(tile('t1', [ACTIVE_TERMINAL_TAB]), { type: 'tile', id: 't2', panels: ['a', WEB_TAB], active: 'a' }));
  expect(port!.of('drop', panel)).toEqual([]);
  await lay(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['a'])));
  expect(port!.of('drop', panel)).toHaveLength(1);
});

// What the user types for a page goes nowhere once the page is gone: Combine's page then has the
// keyboard, and whatever has the focus in it gets the next key.
it.each<[string, (app: Awaited<ReturnType<typeof mount>>) => Promise<void>]>([
  ['crashes', async ({ port }) => { act(() => port!.say('a', { type: 'crashed' })); }],
  ['crashes for good', async ({ port }) => {
    act(() => port!.say('a', { type: 'crashed' }));
    act(() => port!.say('a', { type: 'crashed' }));
  }],
  ['is revoked', async ({ port }) => { act(() => port!.say('a', { type: 'not_allowed' })); }],
  ['is removed', async ({ list }) => { await list([page('b')]); }],
  ['has its tile moved', async ({ lay }) => { await lay(split(tile('t3', ['a', 'b']), tile('t1', [ACTIVE_TERMINAL_TAB]))); }],
  ['has its tile closed', async ({ lay }) => { await lay(tile('t1', [ACTIVE_TERMINAL_TAB])); }],
])('takes the focus from the terminal for a pressed page, and gives it none back when the page %s', async (_what, end) => {
  const app = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['a'])));
  act(() => app.port!.say('a', { type: 'loaded', version: 'v1' }));
  const typed = document.createElement('textarea');
  tileOf('t1').querySelector('.tile-body')!.append(typed);
  typed.focus();
  expect(document.activeElement).toBe(typed);
  act(() => app.port!.say('a', { type: 'pressed' }));
  await act(async () => {});
  expect(document.activeElement).toBe(within(tileOf('t2')).getByRole('tab'));
  await end(app);
  await act(async () => {});
  const at = document.activeElement!;
  expect(at === document.body || at.getAttribute('role') === 'tab').toBe(true);
  expect(at.closest('[data-tile-id="t1"]')).toBeNull();
});

it.each<[string, (app: { port: MemoryWebPagePort; apps: MemoryAppUrlPort }) => void]>([
  ['crashes', ({ port }) => port.say(SHOP_PANEL, { type: 'crashed' })],
  ['is stopped by the host', ({ port }) => port.say(SHOP_PANEL, { type: 'app', app: { type: 'not_approved' } })],
  ['loses its host', ({ port }) => port.say(SHOP_PANEL, { type: 'waiting' })],
  ['is removed', ({ apps }) => apps.list(HOST_A, HERE, [])],
])('gives a terminal nothing of what was typed for an app when it %s', async (_what, end) => {
  const apps = new MemoryAppUrlPort();
  const web = new MemoryWebPagePort();
  apps.onOpen = (opened) => { void web.open(opened, { x: 0, y: 0, width: 0, height: 0, under: false }); };
  await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [WEB_TAB])), [], web, apps);
  act(() => apps.list(HOST_A, HERE, [{ name: 'Shop', url: 'http://localhost:3000/', ports: [], allowed: true }]));
  await act(async () => {});
  act(() => web.say(SHOP_PANEL, { type: 'loaded', version: '' }));
  const typed = document.createElement('textarea');
  tileOf('t1').querySelector('.tile-body')!.append(typed);
  typed.focus();
  act(() => web.say(SHOP_PANEL, { type: 'pressed' }));
  await act(async () => {});
  expect(document.activeElement).toBe(within(strip()).getByRole('tab', { name: 'Shop' }));
  act(() => end({ port: web, apps }));
  await act(async () => {});
  const at = document.activeElement!;
  expect(at === document.body || at.getAttribute('role') === 'tab').toBe(true);
  expect(at.closest('[data-tile-id="t1"]')).toBeNull();
});

it('keeps the shown page when an agent makes another', async () => {
  const { port, list } = await mount(tile('t1', [WEB_TAB]), [page('panel-9')]);
  await list([page('panel-10'), page('panel-9')]);
  expect(within(strip()).getByRole('tab', { selected: true }).textContent).toBe('Page panel-9');
  expect(port!.of('open')).toHaveLength(1);
  // It goes to another only when it is gone.
  await list([page('panel-10')]);
  expect(port!.last('open')).toMatchObject({ panel: 'panel-10' });
});

it('leaves the space of this Mac once it was removed, and opens its page anew when it is back', async () => {
  const web = new MemoryWebPagePort();
  const apps = new MemoryAppUrlPort();
  apps.onOpen = (opened) => { void web.open(opened, { x: 0, y: 0, width: 0, height: 0, under: false }); };
  // Another host that hasn't said yet who it is.
  const other = host('builder', null, { kind: 'connecting' });
  const { hosts, lay, list } = await mount(split(tile('t1', [WEB_TAB]), tile('t2', ['a'])), [page('a')], web, apps);
  act(() => apps.list(HOST_A, HERE, [{ name: 'Shop', url: 'http://localhost:3000/', ports: [], allowed: true }]));
  await click(within(strip()).getByRole('tab', { name: 'Shop' }));
  const opened = () => web.of('open').map((call) => 'panel' in call && call.panel).sort();
  await waitFor(() => expect(opened()).toEqual(['a', SHOP_PANEL].sort()));
  act(() => hosts.push(snapshot([trackerHost([], { connection: { kind: 'removed' }, spaces: [] }), other], '2')));
  await waitFor(() => expect(web.of('drop')).toHaveLength(2));
  expect(tileOf('t1')).toBeNull();
  expect(document.body.textContent).not.toContain('until the host reconnects');
  // The same name and ID, in a row of its own.
  act(() => hosts.push(snapshot([other, trackerHost([], { spaces: [space(HOST_A, HERE, [CLAUDE])], connectionNumber: '2' as DecimalU64 })], '3')));
  await act(async () => {});
  expect(tileOf('t1'), 'nobody opened it').toBeNull();
  await click(screen.getByText('alpha'));
  await lay(split(tile('t1', [WEB_TAB]), tile('t2', ['a'])));
  await list([page('a')]);
  act(() => apps.list(HOST_A, HERE, [{ name: 'Shop', url: 'http://localhost:3000/', ports: [], allowed: true }]));
  await waitFor(() => expect(opened()).toEqual(['a', 'a', SHOP_PANEL, SHOP_PANEL].sort()));
});

it('says so without web pages', async () => {
  const memory = await mount(tile('t1', [WEB_TAB]), [page('a')], null);
  expect(memory.port).toBeNull();
  expect(tileOf('t1').textContent).toContain('is missing');
});

it('every shortcut of the app is one the keyboard monitor takes from a page', () => {
  const { appShortcuts } = JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8')) as { appShortcuts: [string, boolean][] };
  const used = filesUnder(srcRoot, ['.ts', '.tsx']).flatMap((path) =>
    [...read(path).matchAll(/useGlobalShortcut\('([^']+)', [^)]*?(shift: true)?[^)]*\)/g)].map((found) => `${found[1]} ${/shift: true/.test(found[0])}`));
  expect([...new Set(used)].sort()).toEqual(appShortcuts.map(([key, shift]) => `${key} ${shift}`).sort());
});

it('lets no shortcut past a dialog or a question of an app URL', async () => {
  const apps = new MemoryAppUrlPort();
  await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [WEB_TAB])), [], new MemoryWebPagePort(), apps);
  act(() => apps.list(HOST_A, HERE, [{ name: 'Shop', url: 'http://localhost:3000/', ports: [], allowed: true }]));
  await act(async () => {});
  const palette = () => {
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    return document.querySelector('.palette-backdrop');
  };
  await click(screen.getByRole('button', { name: 'Add app URL…' }));
  expect(palette()).toBeNull();
  await click(screen.getByRole('button', { name: 'Cancel' }));
  await click(screen.getByRole('button', { name: 'Page actions' }));
  await click(screen.getByRole('menuitem', { name: 'Remove…' }));
  expect(palette()).toBeNull();
  await click(screen.getByRole('button', { name: 'Cancel' }));
  expect(palette()).not.toBeNull();
});

it('tells the web pages how Combine looks', async () => {
  const { port } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [WEB_TAB])));
  expect(port!.themes).toEqual([pageTheme(DEFAULT_LOOK)]);
});

it("sends what a plugin's page selects and its pressed refresh to the host, and tells it what is selected", async () => {
  const { port, panelPort } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
    ...page('items'), renderer: 'records',
    page: { ...page('items').page!, plugin: { withoutPages: null } },
    plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null, failedGeneration: n(4) },
  }]);
  expect(port!.selections).toEqual([{ space: HERE, values: {} }]);
  act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
  act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
  act(() => port!.say('items', { type: 'select', by: port!.by(), call: 1, key: 'issue', valueJson: '7' }));
  const [sent] = panelPort.selections;
  expect(sent).toMatchObject({ space: HERE, key: 'issue', valueJson: '7', reason: 'gesture' });
  await act(async () => panelPort.emit({ ...sent!, key: 'issue', kind: 'selection_reply', outcome: 'applied', valueJson: '7' }));
  expect(port!.selections.at(-1)).toEqual({ space: HERE, values: { issue: '7' } });
  expect(port!.answers).toEqual([{ view: 4, call: 1, problem: null }]);
  act(() => port!.say('items', { type: 'refresh', by: port!.by() }));
  expect(panelPort.refreshRequests).toHaveLength(1);
  expect(panelPort.refreshRequests[0]).toMatchObject({ panel: 'items', revision: '1', targetGeneration: '4', provenance: 'gesture' });
});

it("puts what a plugin's page asks about in the box under it, unless the user went on to something else", async () => {
  const { port } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
    ...page('items'), renderer: 'records',
    page: { ...page('items').page!, plugin: { withoutPages: null } },
    plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
  }]);
  act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
  act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
  act(() => port!.say('items', { type: 'ask', by: port!.by(), call: 1, label: 'LayoutStore.save', text: 'calls' }));
  expect(port!.answers).toEqual([{ view: 4, call: 1, problem: null }]);
  const box = within(tileOf('t2')).getByRole<HTMLTextAreaElement>('textbox', { name: 'Request about Page items' });
  expect(box.value).toBe('LayoutStore.save\n\n> calls\n\n');
  expect(document.activeElement).toBe(box);
});

/** The field's sizes, of which the test's document has none. */
function sizes(rows: number, width: number, tile: number, thread?: { top: number; height: number; field: () => number }, rest?: () => number): () => void {
  const line = 18;
  const lines = (field: HTMLTextAreaElement) =>
    field.value.split('\n').reduce((sum, text) => sum + Math.max(1, Math.ceil(text.length / width)), 0);
  const height = (field: HTMLElement) => Math.max(52, parseFloat(field.style.height) || rows);
  // How the text is laid out beside the field, to find where its lines begin.
  const ruled = (it: Element) => it.closest('[data-ruler]') !== null;
  Object.defineProperty(Range.prototype, 'getClientRects', { configurable: true, value: function (this: Range) {
    return [new DOMRect(0, Math.floor(this.startOffset / width) * line, 8, line)];
  } });
  const field = (of: (field: HTMLTextAreaElement) => number, other: number) =>
    function (this: HTMLElement) { return ruled(this) ? Math.max(1, Math.ceil(this.textContent!.length / width)) * line : this instanceof HTMLTextAreaElement ? of(this) : this.classList.contains('tile') ? tile : other; };
  const threads = (it: Element) => thread !== undefined && it.classList.contains('request-thread');
  const spies = [
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return threads(this) ? thread!.height : field((it) => height(it) - 2, 100).call(this);
    }),
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      const top = threads(this) ? thread!.top : this instanceof HTMLTextAreaElement ? thread?.field() ?? 0 : 0;
      return new DOMRect(0, top, 0, 0);
    }),
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(field(height, 100)),
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      const inside = rest !== undefined && this.classList.contains('request-thread') ? this.querySelector('textarea') : null;
      // The line under the field is as high as any other element here, with the gap before it.
      const note = this.querySelector('[data-testid="thread-hidden"]') === null ? 0 : 108;
      return inside !== null ? height(inside) + note + rest!() : field((it) => Math.max(height(it) - 2, lines(it) * line + 12), 100).call(this);
    }),
  ];
  return () => {
    spies.forEach((spy) => spy.mockRestore());
    Reflect.deleteProperty(Range.prototype, 'getClientRects');
  };
}

it("shows what a page put in the box as far as the tile allows, and sends it only once all of it was in sight", async () => {
  const restore = sizes(52, 60, 500);
  try {
    const { port, panelPort } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
      ...page('items'), renderer: 'records',
      page: { ...page('items').page!, plugin: { withoutPages: null } },
      plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
    }]);
    act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
    act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
    // The longest text the app lets through.
    const text = Array.from({ length: 20 }, () => 'x'.repeat(203)).join('\n');
    act(() => port!.say('items', { type: 'ask', by: port!.by(), call: 1, label: 'l'.repeat(128), text }));
    const box = within(tileOf('t2')).getByTestId<HTMLTextAreaElement>('thread-text');
    const send = within(tileOf('t2')).getByTestId('thread-send');
    // Three quarters of the tile, less what the rest of the thread takes, and the line under the field, on top
    // of the least height.
    expect(box.style.height).toBe('299px');
    expect(box.scrollTop).toBe(0);
    const note = () => within(tileOf('t2')).queryByTestId('thread-hidden')?.textContent;
    expect(note()).toMatch(/^[0-9]+ more lines below. Scroll through all of it to send.$/);
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 1_050)); });
    expect(send.getAttribute('aria-disabled')).toBe('true');
    fireEvent.keyDown(box, { key: 'Enter', metaKey: true });
    fireEvent.click(send);
    expect(panelPort.threadRequests).toEqual([]);
    const to = (top: number) => {
      box.scrollTop = Math.min(top, box.scrollHeight - box.clientHeight);
      fireEvent.scroll(box);
    };
    // What the user types at the end jumps there, over what they haven't seen.
    fireEvent.change(box, { target: { value: `${box.value}why?` } });
    to(Infinity);
    expect(note()).toMatch(/^[0-9]+ more lines above. Scroll through all of it to send.$/);
    fireEvent.keyDown(box, { key: 'Enter', metaKey: true });
    fireEvent.click(send);
    expect(panelPort.threadRequests).toEqual([]);
    expect(send.getAttribute('aria-disabled')).toBe('true');
    // Up again, and through it, as the user reads. A gap stays one.
    const step = box.clientHeight - 20;
    for (const top of [0, step, step * 3, step * 4, Infinity]) to(top);
    expect(send.getAttribute('aria-disabled')).toBe('true');
    // Lines deleted above bring what wasn't seen to where something was.
    const whole = box.value;
    box.scrollTop = Infinity;
    fireEvent.change(box, { target: { value: whole.split('\n').slice(9).join('\n') } });
    to(Infinity);
    expect(send.getAttribute('aria-disabled')).toBe('true');
    // There it is seen.
    to(0);
    expect(send.getAttribute('aria-disabled')).toBeNull();
    fireEvent.change(box, { target: { value: whole } });
    for (let top = 0; top < box.scrollHeight; top += step) to(top);
    to(Infinity);
    expect(note()).toMatch(/^[0-9]+ more lines above$/);
    expect(send.getAttribute('aria-disabled')).toBeNull();
    // Once is enough.
    to(0);
    expect(send.getAttribute('aria-disabled')).toBeNull();
    // What the user writes in the midst of it is in sight, and the rest was.
    fireEvent.change(box, { target: { value: whole.replace('\n', ' why?\n') } });
    expect(send.getAttribute('aria-disabled')).toBeNull();
  } finally {
    restore();
  }
});

it.each([['why?'], ['']])("the page's text that comes back after the user wrote %j in its place has to be seen", async (instead) => {
  const restore = sizes(52, 60, 260);
  try {
    const { port, panelPort } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
      ...page('items'), renderer: 'records',
      page: { ...page('items').page!, plugin: { withoutPages: null } },
      plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
    }]);
    act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
    act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
    const text = Array.from({ length: 20 }, (_, at) => `line ${at}`).join('\n');
    act(() => port!.say('items', { type: 'ask', by: port!.by(), call: 1, label: 'save', text }));
    const box = within(tileOf('t2')).getByTestId<HTMLTextAreaElement>('thread-text');
    const send = () => within(tileOf('t2')).getByTestId('thread-send');
    const whole = box.value;
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 1_050)); });
    for (let again = 0; again < 2; again += 1) {
      fireEvent.change(box, { target: { value: instead } });
      expect(send().getAttribute('aria-disabled')).toBe(instead === '' ? 'true' : null);
      fireEvent.change(box, { target: { value: whole } });
      expect(send().getAttribute('aria-disabled')).toBe('true');
      expect(within(tileOf('t2')).getByTestId('thread-hidden').textContent).toMatch(/Scroll through all of it to send.$/);
      fireEvent.keyDown(box, { key: 'Enter', metaKey: true });
      expect(panelPort.threadRequests).toEqual([]);
      for (let top = 0; top < box.scrollHeight; top += 18) {
        box.scrollTop = Math.min(top, box.scrollHeight - box.clientHeight);
        fireEvent.scroll(box);
      }
      expect(send().getAttribute('aria-disabled')).toBeNull();
      box.scrollTop = 0;
    }
    // Closed empty, the box is the user's own again.
    fireEvent.change(box, { target: { value: '' } });
    fireEvent.keyDown(box, { key: 'Escape' });
    await click(within(tileOf('t2')).getByTestId('panel-ask'));
    const own = within(tileOf('t2')).getByTestId<HTMLTextAreaElement>('thread-text');
    expect(document.activeElement).toBe(own);
    fireEvent.change(own, { target: { value: whole } });
    expect(send().getAttribute('aria-disabled')).toBeNull();
  } finally {
    restore();
  }
});

it('a wheel with large steps turns a filled box no further than it shows', async () => {
  const restore = sizes(52, 60, 260);
  try {
    const { port } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
      ...page('items'), renderer: 'records',
      page: { ...page('items').page!, plugin: { withoutPages: null } },
      plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
    }]);
    act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
    act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
    act(() => port!.say('items', { type: 'ask', by: port!.by(), call: 1, label: 'save', text: Array.from({ length: 20 }, () => 'line').join('\n') }));
    const box = within(tileOf('t2')).getByTestId<HTMLTextAreaElement>('thread-text');
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 1_050)); });
    const most = () => box.scrollHeight - box.clientHeight;
    // Several steps before it is drawn again go no further than one.
    const wheel = (deltaY: number) => {
      const goes = [fireEvent.wheel(box, { deltaY }), fireEvent.wheel(box, { deltaY })][0];
      box.scrollTop = Math.max(0, Math.min(box.scrollTop, most()));
      fireEvent.scroll(box);
      return goes;
    };
    expect(wheel(10)).toBe(false);
    expect(box.scrollTop).toBe(20);
    for (let turns = 0; turns < 40 && box.scrollTop < most(); turns += 1) expect(wheel(2_000)).toBe(false);
    expect(within(tileOf('t2')).getByTestId('thread-send').getAttribute('aria-disabled')).toBeNull();
    // At its end the wheel is the thread's.
    expect(wheel(2_000)).toBe(true);
  } finally {
    restore();
  }
});

it('fits the field again when only the rest of its thread needs more room', async () => {
  let rest = 48;
  const restore = sizes(52, 60, 500, undefined, () => rest);
  const fits: (() => void)[] = [];
  vi.stubGlobal('ResizeObserver', class {
    constructor(private readonly told: () => void) {}
    observe(it: Element) { if (it instanceof HTMLTextAreaElement) fits.push(this.told); }
    unobserve() {}
    disconnect() {}
  });
  try {
    const { port } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
      ...page('items'), renderer: 'records',
      page: { ...page('items').page!, plugin: { withoutPages: null } },
      plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
    }]);
    act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
    act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
    act(() => port!.say('items', { type: 'ask', by: port!.by(), call: 1, label: 'save', text: 'x\n'.repeat(19) }));
    const box = within(tileOf('t2')).getByTestId<HTMLTextAreaElement>('thread-text');
    // Once more with the line under the field there.
    act(() => fits.forEach((told) => told()));
    const before = parseFloat(box.style.height);
    // The buttons take a second row, in a tile as high as before.
    rest += 34;
    act(() => fits.forEach((told) => told()));
    expect(parseFloat(box.style.height)).toBe(before - 34);
  } finally {
    vi.unstubAllGlobals();
    restore();
  }
});

it('a field below the part of its thread that is in sight counts as not seen', async () => {
  let field = 700;
  const restore = sizes(52, 60, 500, { top: 300, height: 200, field: () => field });
  try {
    const { port } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
      ...page('items'), renderer: 'records',
      page: { ...page('items').page!, plugin: { withoutPages: null } },
      plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
    }]);
    act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
    act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
    const style = document.createElement('style');
    style.textContent = '.request-thread { overflow-y: auto; }';
    document.head.append(style);
    act(() => port!.say('items', { type: 'ask', by: port!.by(), call: 1, label: 'save', text: 'calls' }));
    const send = within(tileOf('t2')).getByTestId('thread-send');
    const thread = within(tileOf('t2')).getByTestId('thread-text').closest('.request-thread')!;
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 1_050)); });
    expect(send.getAttribute('aria-disabled')).toBe('true');
    // Its first lines, and then all of it.
    field = 470;
    fireEvent.scroll(thread);
    expect(send.getAttribute('aria-disabled')).toBe('true');
    field = 390;
    fireEvent.scroll(thread);
    expect(send.getAttribute('aria-disabled')).toBeNull();
    style.remove();
  } finally {
    restore();
  }
});

it.each(['t1', 't2'])('a filled box takes the focus from nothing in tile %s that the user went on to before it is drawn', async (where) => {
  const { port } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
    ...page('items'), renderer: 'records',
    page: { ...page('items').page!, plugin: { withoutPages: null } },
    plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
  }]);
  act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
  act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
  const other = document.createElement('textarea');
  tileOf(where).append(other);
  act(() => {
    port!.say('items', { type: 'ask', by: port!.by(), call: 1, label: 'save', text: '' });
    other.focus();
  });
  expect(port!.answers).toMatchObject([{ call: 1, problem: null }]);
  expect(within(tileOf('t2')).getByTestId<HTMLTextAreaElement>('thread-text').value).toBe('save\n\n');
  expect(document.activeElement).toBe(other);
});

it("a page's ask takes the keyboard from no terminal the user went on to", async () => {
  const { port } = await mount(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['items'])), [{
    ...page('items'), renderer: 'records',
    page: { ...page('items').page!, plugin: { withoutPages: null } },
    plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
  }]);
  act(() => port!.say('items', { type: 'loaded', version: 'v1' }));
  act(() => port!.say('items', { type: 'document', view: 4, document: 1 }));
  act(() => port!.say('items', { type: 'pressed' }));
  // The terminal's own field stands for the terminal here.
  const terminal = document.createElement('textarea');
  tileOf('t1').append(terminal);
  terminal.focus();
  act(() => port!.say('items', { type: 'ask', by: port!.by(), call: 1, label: 'save', text: '' }));
  expect(port!.answers).toMatchObject([{ call: 1, problem: { why: 'busy' } }]);
  expect(document.activeElement).toBe(terminal);
  act(() => port!.say('items', { type: 'pressed' }));
  act(() => port!.say('items', { type: 'ask', by: port!.by(), call: 2, label: 'save', text: '' }));
  expect(port!.answers.at(-1)).toMatchObject({ call: 2, problem: null });
});
