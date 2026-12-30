import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import {
  type ClosedPanel,
  type PanelContent,
  PanelRequestError,
  type PanelSummary,
  type PanelsEvent,
  parsePanelsChanged,
} from '../../src/model/panels';
import { App } from '../../src/shell/App';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import type { PopupBoxes } from '../../src/model/popupBox';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { MemoryPanelPort, loadPanelsEventFixture } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const PATH = '/src/alpha';
const connected = { kind: 'connected' } as const;

function saved(): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: { [PATH]: { spaceId: PATH, focusedTile: null, activeTerminal: null, activeTabs: {} } },
  };
}

function summary(id: string, title: string | null = null): PanelSummary {
  return { id, title, renderer: 'markdown', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent' };
}

function content(id: string): PanelContent {
  return {
    space: PATH,
    id,
    revision: '1' as DecimalU64,
    renderer: 'markdown',
    source: `# ${id}`,
    state: 'validated',
    error: null,
  };
}

function tiles(count: number): LayoutNode {
  const tile = (n: number): LayoutNode => ({ type: 'tile', id: `t${n}`, panels: [`p${n}`], active: `p${n}` });
  let node = tile(count - 1);
  for (let n = count - 2; n >= 0; n -= 1) node = { type: 'split', dir: 'h', ratio: 0.5, a: tile(n), b: node };
  return node;
}

function layoutOf(root: LayoutNode): LayoutSnapshot {
  return { space: PATH, layoutRevision: '1' as DecimalU64, tabs: oneTab(root), readOnly: false, error: null, dropped: null };
}

function hostsPortOf(): MemoryHostsPort {
  return new MemoryHostsPort(snapshot([host('mac', HOST_A, connected, [space(HOST_A, PATH), space(HOST_A, '/src/beta')])]));
}

async function mount(panelPort: MemoryPanelPort, hostsPort: MemoryHostsPort = hostsPortOf(), popups: PopupBoxes = {}) {
  const layoutPort = new MemoryLayoutPort();
  const clientStatePort = new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, saved()]]));
  clientStatePort.popups = popups;
  layoutPort.onWatch = (_host, _space, request) => { panelPort.watchRequest = request; };
  render(
    <App
      terminalPort={new MemoryTerminalPort()}
      port={hostsPort}
      clientStatePort={clientStatePort}
      layoutPort={layoutPort}
      panelPort={panelPort}
      newTileId={() => 't-new'}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panelPort.listenerCount()).toBe(2));
  return layoutPort;
}

const states = () =>
  [...document.querySelectorAll('section.view-panel')].map((node) => node.getAttribute('data-view-state'));

describe('App with panels', () => {
  it('a_listed_panel_is_fetched_and_shown_in_its_tile', async () => {
    const fixture = loadPanelsEventFixture();
    const panelPort = new MemoryPanelPort();
    const reply = parsePanelsChanged(fixture.panel);
    if (reply.kind !== 'panel') throw new Error('a panel reply');
    panelPort.autoAnswer({ notes: { ...reply.panel, space: PATH } });
    const layoutPort = await mount(panelPort);
    act(() =>
      layoutPort.push(
        HOST_A,
        layoutOf({ type: 'tile', id: 't1', panels: ['notes', 'classes'], active: 'notes' }),
      ),
    );
    const list = parsePanelsChanged(fixture.list);
    if (list.kind !== 'list') throw new Error('a list');
    act(() => panelPort.emit({ ...list, request: panelPort.watchRequest, hostId: HOST_A, list: { ...list.list, space: PATH } }));
    await waitFor(() =>
      expect(document.querySelector('[data-tile-id="t1"] section.view-panel')?.getAttribute('data-view-state')).toBe('rendered'),
    );
    const tile = document.querySelector('[data-tile-id="t1"]') as HTMLElement;
    expect(tile.querySelector('h1')?.textContent).toBe('Notes');
    expect(tile.querySelector('[role="tab"][data-panel-id="classes"]')?.textContent).toBe('Class diagram');
    expect(tile.querySelector('[role="tab"][data-panel-id="notes"]')?.textContent).toBe('notes');
    expect(panelPort.sends.map((s) => [s.hostId, s.space, s.panel])).toEqual([[HOST_A, PATH, 'notes']]);
    expect(panelPort.reports).toHaveLength(1);
    expect(panelPort.reports[0]?.report).toMatchObject({ panel: 'notes', revision: '12', status: 'rendered' });
  });

  it('twenty_four_panel_tiles_are_all_fetched_without_tripping_the_daemon_limit', async () => {
    const panelPort = new MemoryPanelPort();
    expect(panelPort.daemonLimit).toBe(16);
    panelPort.autoAnswer((panel) => content(panel));
    const layoutPort = await mount(panelPort);
    act(() => layoutPort.push(HOST_A, layoutOf(tiles(24))));
    const ids = Array.from({ length: 24 }, (_, n) => `p${n}`);
    act(() =>
      panelPort.emit({
        kind: 'list', nativeSession: '1' as DecimalU64,
        hostId: HOST_A,
        request: null,
        list: { space: PATH, panels: ids.map((id) => summary(id)), closedPanels: [], skipped: [], error: null },
      }),
    );
    await waitFor(() => expect(states()).toEqual(Array(24).fill('rendered')), { timeout: 10_000 });
    expect(panelPort.sends).toHaveLength(24);
    expect(panelPort.maxOutstanding).toBeLessThanOrEqual(4);
    expect(panelPort.tripped).toBe(false);
  });

  it('keeps the shown panel through a disconnect and reports again after the reconnect', async () => {
    const panelPort = new MemoryPanelPort();
    panelPort.autoAnswer((panel) => content(panel));
    const layoutPort = await mount(panelPort);
    act(() => layoutPort.push(HOST_A, layoutOf(tiles(1))));
    const list = {
      kind: 'list' as const, nativeSession: '1' as DecimalU64,
      hostId: HOST_A,
      request: null,
      list: { space: PATH, panels: [summary('p0')], closedPanels: [], skipped: [], error: null },
    };
    act(() => panelPort.emit(list));
    await waitFor(() => expect(panelPort.reports).toHaveLength(1));
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    expect(states()).toEqual(['rendered']);
    await act(async () => {});
    act(() => layoutPort.push(HOST_A, layoutOf(tiles(1))));
    act(() => panelPort.emit({ ...list, nativeSession: panelPort.nativeSession, request: panelPort.watchRequest }));
    await waitFor(() => expect(panelPort.reports).toHaveLength(2));
    expect(panelPort.sends).toHaveLength(1);
  });
});

describe('App panel placement and close', () => {
  const lived = (id: string, lifetime: PanelSummary['lifetime']): PanelSummary => ({ ...summary(id), lifetime });

  async function setup(root?: LayoutNode) {
    const panelPort = new MemoryPanelPort();
    panelPort.autoAnswer((panel) => content(panel));
    const layoutPort = await mount(panelPort);
    act(() =>
      layoutPort.push(
        HOST_A,
        layoutOf(
          root ?? {
            type: 'split',
            dir: 'h',
            ratio: 0.5,
            a: { type: 'tile', id: 't1', panels: ['p1', 'p2', 'ghost'], active: 'p1' },
            b: { type: 'tile', id: 't2', panels: ['p4'], active: 'p4' },
          },
        ),
      ),
    );
    act(() =>
      panelPort.emit({
        kind: 'list', nativeSession: '1' as DecimalU64,
        hostId: HOST_A,
        request: null,
        list: {
          space: PATH,
          panels: [
            lived('p1', 'scratch'),
            lived('p2', 'persistent'),
            lived('p3', 'persistent'),
            lived('p4', 'persistent'),
            lived('p5', 'scratch'),
            lived('p6', 'scratch'),
          ],
          closedPanels: [],
          skipped: [],
          error: null,
        },
      }),
    );
    await waitFor(() => expect(document.querySelector('[data-panel-id="p1"]')?.getAttribute('data-panel-entry')).toBe('listed'));
    return { panelPort, layoutPort };
  }

  const mutates = (layoutPort: MemoryLayoutPort) => layoutPort.calls.filter((call) => call.kind === 'mutate');
  const button = (name: string) => screen.getByRole('button', { name });
  // A pointer click, as opposed to the keyboard-made one (`detail` 0) a held palette key can cause.
  const press = (name: string) => fireEvent.click(button(name), { detail: 1 });
  const listOf = (panels: PanelSummary[], closedPanels: ClosedPanel[] = []): PanelsEvent => ({
    kind: 'list', nativeSession: '1' as DecimalU64,
    hostId: HOST_A,
    request: null,
    list: { space: PATH, panels, closedPanels, skipped: [], error: null },
  });
  const all = (revision = '1'): PanelSummary[] =>
    ['p1', 'p2', 'p3', 'p4', 'p5', 'p6'].map((id) => ({
      ...lived(id, id === 'p1' || id === 'p5' || id === 'p6' ? 'scratch' : 'persistent'),
      revision: revision as DecimalU64,
    }));
  // Delivers an event the way the host does between renders: React is not told to flush it.
  const outsideAct = (deliver: () => void) => {
    const environment = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    environment.IS_REACT_ACT_ENVIRONMENT = false;
    try {
      deliver();
    } finally {
      environment.IS_REACT_ACT_ENVIRONMENT = true;
    }
  };
  const openPalette = () => fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const choose = (label: string | RegExp, detail?: string) => {
    const option = screen
      .getAllByRole('option')
      .find((o) => (typeof label === 'string' ? o.querySelector('.label')?.textContent === label : label.test(o.textContent ?? '')) && (detail === undefined || (o.querySelector('.detail')?.textContent ?? '').includes(detail)));
    if (option === undefined) throw new Error(`no option ${String(label)}`);
    fireEvent.click(option);
  };
  const focused = () => document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
  const selectedTab = (tile: string) =>
    document.querySelector(`[data-tile-id="${tile}"] [role="tab"][aria-selected="true"]`)?.getAttribute('data-panel-id');

  it('× on a persistent panel asks Close panel? before closing', async () => {
    const { panelPort, layoutPort } = await setup();
    fireEvent.click(button('Close panel p2'));
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('Close panel?');
    expect(dialog.textContent).toContain(
      'Closing p2 takes it off the screen. Its files stay in the project, and you can reopen it from ⌘K.',
    );
    expect(button('Close').className).not.toContain('button-danger');
    expect(document.activeElement).toBe(button('Cancel'));
    expect(panelPort.actions).toEqual([]);
    press('Cancel');
    expect(panelPort.actions).toEqual([]);
    fireEvent.click(button('Close panel p2'));
    press('Close');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(panelPort.actions.map((a) => [a.kind, a.hostId, a.space, a.panel])).toEqual([['close', HOST_A, PATH, 'p2']]);
    expect(button('Close panel p2').getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(button('Close panel p2'), { detail: 1 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    await act(async () => panelPort.actions[0]?.resolve());
    expect(mutates(layoutPort)).toEqual([]);
    expect(document.querySelector('[data-panel-id="p2"]')).not.toBeNull();
    expect(button('Close panel p2').hasAttribute('aria-disabled')).toBe(false);
  });

  it('Close confirmed from the keyboard returns the focus to the tab’s × while the call is out', async () => {
    const { panelPort } = await setup();
    const close = button('Close panel p2');
    close.focus();
    fireEvent.click(close, { detail: 0 });
    expect(document.activeElement).toBe(button('Cancel'));
    fireEvent.click(button('Close'), { detail: 0 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['close', 'p2']]);
    expect(document.activeElement).toBe(button('Close panel p2'));
    await act(async () => panelPort.actions[0]?.resolve());
  });

  it('closing a scratch tab asks first; Cancel sends nothing', async () => {
    const { panelPort } = await setup();
    fireEvent.click(button('Close panel p1'));
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('Close scratch panel?');
    expect(dialog.textContent).toContain("Closing p1 deletes its content, and it can't be restored. Pin it first to keep it in the project.");
    expect(document.activeElement).toBe(button('Cancel'));
    press('Cancel');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(panelPort.actions).toEqual([]);
    fireEvent.click(button('Close panel p1'));
    fireEvent.keyDown(screen.getByRole('alertdialog'), { key: 'Escape' });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(panelPort.actions).toEqual([]);
    fireEvent.click(button('Close panel p1'));
    press('Close and delete');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['close', 'p1']]);
  });

  it('the scratch question keeps its wording and danger button', async () => {
    await setup();
    fireEvent.click(button('Close panel p1'));
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('Close scratch panel?');
    expect(button('Close and delete').className).toContain('button-danger');
    expect(screen.queryByRole('button', { name: 'Close' })).toBeNull();
  });

  it('confirming sends close_panel with the revision the question showed', async () => {
    const { panelPort } = await setup();
    act(() => panelPort.emit(listOf(all('7'))));
    fireEvent.click(button('Close panel p2'));
    // The panel changes again while the question is open: the question goes, and a new one has the new revision.
    act(() => panelPort.emit(listOf(all('8'))));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    fireEvent.click(button('Close panel p2'));
    press('Close');
    expect(panelPort.actions.map((a) => [a.kind, a.panel, a.revision])).toEqual([['close', 'p2', '8']]);
  });

  it('a failed close shows its error text', async () => {
    const { panelPort } = await setup();
    fireEvent.click(button('Close panel p2'));
    press('Close');
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError('panel_busy', 'it is busy')));
    expect((await screen.findByText("Couldn't close p2: it is busy")).getAttribute('role')).toBe('alert');
  });

  it("a stale close shows Couldn't close <label>: <text>", async () => {
    const { panelPort } = await setup();
    fireEvent.click(button('Close panel p2'));
    press('Close');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    const text = "the panel p2 has changed since revision 1, so it wasn't closed";
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError('stale_panel', text)));
    expect((await screen.findByText(`Couldn't close p2: ${text}`)).getAttribute('role')).toBe('alert');
  });

  it('a failed pin shows its error text', async () => {
    const { panelPort } = await setup();
    fireEvent.click(button('Pin panel p1'));
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['pin', 'p1']]);
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError(null, 'no room')));
    expect(await screen.findByText("Couldn't pin p1: no room")).not.toBeNull();
  });

  it("a missing tab's close sends remove_panel", async () => {
    const { panelPort, layoutPort } = await setup();
    fireEvent.click(button('Close panel ghost'));
    await waitFor(() => expect(mutates(layoutPort)).toHaveLength(1));
    expect(mutates(layoutPort)[0]).toMatchObject({ ops: [{ op: 'remove_panel', panel: 'ghost' }] });
    expect(panelPort.actions).toEqual([]);
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('palette Close panel and Pin panel act on the focused tab', async () => {
    const { panelPort } = await setup({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['p1', 'p2'], active: 'p1' },
      b: { type: 'tile', id: 't2', panels: ['p4', 'p5'], active: 'p5' },
    });
    fireEvent.click(document.querySelector('[data-tile-id="t2"] .tile-body') as HTMLElement);
    expect(focused()).toBe('t2');
    openPalette();
    choose('Pin panel');
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['pin', 'p5']]);
    openPalette();
    choose('Close panel');
    expect(screen.getByRole('alertdialog').textContent).toContain('Closing p5');
    press('Close and delete');
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['pin', 'p5'], ['close', 'p5']]);
  });

  it("the palette's Close panel asks for a persistent panel", async () => {
    const { panelPort } = await setup({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['p2'], active: 'p2' },
      b: { type: 'tile', id: 't2', panels: ['p1'], active: 'p1' },
    });
    openPalette();
    choose('Close panel');
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('Close panel?');
    expect(dialog.textContent).toContain('Closing p2');
    expect(panelPort.actions).toEqual([]);
    press('Close');
    expect(panelPort.actions.map((a) => [a.kind, a.panel, a.revision])).toEqual([['close', 'p2', '1']]);
  });

  it("the palette's Enter is still held when its question opens, and can't answer it until released", async () => {
    const { panelPort } = await setup({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['p2'], active: 'p2' },
      b: { type: 'tile', id: 't2', panels: ['p1'], active: 'p1' },
    });
    openPalette();
    const input = screen.getByRole('combobox');
    fireEvent.change(input, { target: { value: 'Close panel' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    screen.getByRole('alertdialog');
    // The held Enter turns into a click with no pointer: it is not an answer.
    fireEvent.click(button('Close'), { detail: 0 });
    fireEvent.click(button('Cancel'), { detail: 0 });
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    expect(panelPort.actions).toEqual([]);
    fireEvent.keyUp(document.body, { key: 'Enter' });
    fireEvent.click(button('Close'), { detail: 0 });
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['close', 'p2']]);
  });

  it('a question opened by the pointer takes a click with no key behind it', async () => {
    const { panelPort } = await setup();
    fireEvent.click(button('Close panel p2'), { detail: 1 });
    fireEvent.click(button('Cancel'), { detail: 0 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    fireEvent.click(button('Close panel p2'), { detail: 1 });
    fireEvent.click(button('Close'), { detail: 0 });
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['close', 'p2']]);
  });

  it('a pointer click on × while Enter is down elsewhere opens a question with no hold', async () => {
    const { panelPort } = await setup();
    // Enter is down on the page, but the × is clicked with the mouse: that Enter didn't open it.
    fireEvent.keyDown(document.body, { key: 'Enter' });
    fireEvent.click(button('Close panel p2'), { detail: 1 });
    fireEvent.click(button('Cancel'), { detail: 0 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    fireEvent.click(button('Close panel p2'), { detail: 1 });
    fireEvent.click(button('Close'), { detail: 0 });
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['close', 'p2']]);
    fireEvent.keyUp(document.body, { key: 'Enter' });
  });

  it('Enter on a focused × opens a question its held Enter cannot answer', async () => {
    const { panelPort } = await setup();
    const close = button('Close panel p2');
    close.focus();
    fireEvent.keyDown(close, { key: 'Enter' });
    fireEvent.click(close, { detail: 0 });
    fireEvent.click(button('Close'), { detail: 0 });
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    expect(panelPort.actions).toEqual([]);
    fireEvent.keyUp(document.body, { key: 'Enter' });
    fireEvent.click(button('Close'), { detail: 0 });
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['close', 'p2']]);
  });

  it("a key-opened question's hold ends when the window loses focus", async () => {
    await setup({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['p2'], active: 'p2' },
      b: { type: 'tile', id: 't2', panels: ['p1'], active: 'p1' },
    });
    openPalette();
    const input = screen.getByRole('combobox');
    fireEvent.change(input, { target: { value: 'Close panel' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.click(button('Cancel'), { detail: 0 });
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    // The window loses focus before Enter is let go, so its keyup never comes.
    fireEvent.blur(window);
    fireEvent.click(button('Cancel'), { detail: 0 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('a stored tab choice decides which panel the palette actions act on', async () => {
    const { panelPort } = await setup({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['p1', 'p2'], active: 'p1' },
      b: { type: 'tile', id: 't2', panels: ['p4', 'p5'], active: 'p4' },
    });
    fireEvent.click(document.querySelector('[data-tile-id="t2"] [data-panel-id="p5"]') as HTMLElement);
    openPalette();
    choose('Pin panel');
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['pin', 'p5']]);
  });

  const twoTiles: LayoutNode = {
    type: 'split',
    dir: 'h',
    ratio: 0.5,
    a: { type: 'tile', id: 't1', panels: ['p1', 'p6'], active: 'p1' },
    b: { type: 'tile', id: 't2', panels: ['p4'], active: 'p4' },
  };

  it('the confirm dialog closes as a Cancel when the layout goes offline', async () => {
    const { panelPort, layoutPort } = await setup(twoTiles);
    fireEvent.click(button('Close panel p1'));
    expect(screen.getByRole('alertdialog')).not.toBeNull();
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(panelPort.actions).toEqual([]);
  });

  it('the confirm dialog closes as a Cancel when the layout turns read-only', async () => {
    const { panelPort, layoutPort } = await setup(twoTiles);
    fireEvent.click(button('Close panel p1'));
    expect(screen.getByRole('alertdialog')).not.toBeNull();
    act(() => layoutPort.push(HOST_A, { ...layoutOf(twoTiles), layoutRevision: '2' as DecimalU64, readOnly: true }));
    // The dialog goes away on its own: nothing is clicked.
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(screen.queryByRole('button', { name: 'Close and delete' })).toBeNull();
    expect(panelPort.actions).toEqual([]);
  });

  it('Cmd+K does not open the palette over the confirm dialog', async () => {
    await setup(twoTiles);
    fireEvent.click(button('Close panel p1'));
    expect(screen.getByRole('alertdialog')).not.toBeNull();
    openPalette();
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    press('Cancel');
    openPalette();
    expect(screen.getByRole('dialog', { name: 'Command palette' })).not.toBeNull();
  });

  it('a read-only layout disables every tab × and Pin, as the palette has no panel actions', async () => {
    const { panelPort, layoutPort } = await setup(twoTiles);
    act(() => layoutPort.push(HOST_A, { ...layoutOf(twoTiles), layoutRevision: '2' as DecimalU64, readOnly: true }));
    await waitFor(() => expect((button('Close panel p4') as HTMLButtonElement).disabled).toBe(true));
    for (const name of ['Close panel p1', 'Close panel p6', 'Pin panel p1', 'Pin panel p6']) {
      const control = button(name) as HTMLButtonElement;
      expect(control.disabled, name).toBe(true);
      expect(control.title, name).toBe('This layout is read-only');
    }
    openPalette();
    expect(screen.queryByRole('option', { name: /Close panel/ })).toBeNull();
    expect(panelPort.actions).toEqual([]);
  });

  it('Tab cycles between the two buttons of the confirm dialog', async () => {
    await setup(twoTiles);
    fireEvent.click(button('Close panel p1'));
    const dialog = screen.getByRole('alertdialog');
    expect(document.activeElement).toBe(button('Cancel'));
    fireEvent.keyDown(dialog, { key: 'Tab' });
    expect(document.activeElement).toBe(button('Close and delete'));
    fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(button('Cancel'));
    fireEvent.keyDown(dialog, { key: 'Tab' });
    fireEvent.keyDown(dialog, { key: 'Tab' });
    expect(document.activeElement).toBe(button('Cancel'));
  });

  it('choosing a placed panel makes its tab active and focuses its tile', async () => {
    await setup();
    expect(focused()).toBe('t1');
    openPalette();
    choose(/^p4/);
    await waitFor(() => expect(focused()).toBe('t2'));
    openPalette();
    choose(/^p2/);
    await waitFor(() => expect(focused()).toBe('t1'));
    expect(selectedTab('t1')).toBe('p2');
  });

  it('choosing a panel in no tile adds it to the focused tile and focuses where it lands', async () => {
    const { layoutPort } = await setup();
    fireEvent.click(document.querySelector('[data-tile-id="t1"] [role="tab"]') as HTMLElement);
    openPalette();
    choose(/^p3/, 'not in a tile');
    await waitFor(() => expect(mutates(layoutPort)).toHaveLength(1));
    expect(mutates(layoutPort)[0]).toMatchObject({ ops: [{ op: 'add_panel', panel: 'p3', tile: 't1' }] });
    expect(focused()).toBe('t1');
    act(() =>
      layoutPort.push(
        HOST_A,
        {
          ...layoutOf({
            type: 'split',
            dir: 'h',
            ratio: 0.5,
            a: { type: 'tile', id: 't1', panels: ['p1', 'p2', 'ghost'], active: 'p1' },
            b: { type: 'tile', id: 't2', panels: ['p4', 'p3'], active: 'p3' },
          }),
          layoutRevision: '2' as DecimalU64,
        },
        '2' as DecimalU64,
      ),
    );
    await waitFor(() => expect(focused()).toBe('t2'));
    expect(selectedTab('t2')).toBe('p3');
  });

  describe('the close question follows its panel', () => {
    const asking = async (id: string) => {
      const rig = await setup();
      fireEvent.click(button(`Close panel ${id}`));
      expect(screen.getByRole('alertdialog')).not.toBeNull();
      return rig;
    };
    const without = (id: string, extra: PanelSummary[] = []) => [...all().filter((p) => p.id !== id), ...extra];
    const gone = () => expect(screen.queryByRole('alertdialog')).toBeNull();

    it('the persistent question is dropped when its panel goes', async () => {
      const { panelPort } = await asking('p2');
      act(() => panelPort.emit(listOf(without('p2'))));
      gone();
      expect(panelPort.actions).toEqual([]);
    });

    it('the persistent question is dropped when its panel becomes scratch', async () => {
      const { panelPort } = await asking('p2');
      act(() => panelPort.emit(listOf(without('p2', [lived('p2', 'scratch')]))));
      gone();
      expect(panelPort.actions).toEqual([]);
    });

    it('the scratch question is dropped when its panel becomes persistent', async () => {
      const { panelPort } = await asking('p1');
      act(() => panelPort.emit(listOf(without('p1', [lived('p1', 'persistent')]))));
      gone();
      expect(panelPort.actions).toEqual([]);
    });

    it('a removal and a same-ID scratch replacement in one batch drop the question', async () => {
      const { panelPort } = await asking('p1');
      act(() => {
        panelPort.emit(listOf(without('p1')));
        panelPort.emit(listOf(without('p1', [{ ...lived('p1', 'scratch'), revision: '2' as DecimalU64 }])));
      });
      gone();
      expect(panelPort.actions).toEqual([]);
    });

    it('a persistent-to-scratch replacement in one batch drops the question', async () => {
      const { panelPort } = await asking('p2');
      act(() => {
        panelPort.emit(listOf(without('p2')));
        panelPort.emit(listOf(without('p2', [{ ...lived('p2', 'scratch'), revision: '2' as DecimalU64 }])));
      });
      gone();
      expect(panelPort.actions).toEqual([]);
    });

    it('a same-lifetime replacement in one batch drops the question', async () => {
      const { panelPort } = await asking('p2');
      act(() => {
        panelPort.emit(listOf(without('p2')));
        panelPort.emit(listOf(without('p2', [{ ...lived('p2', 'persistent'), revision: '2' as DecimalU64 }])));
      });
      gone();
      expect(panelPort.actions).toEqual([]);
    });

    it('a replacement received before the next render is not closed', async () => {
      const { panelPort } = await asking('p2');
      const confirm = button('Close');
      outsideAct(() => panelPort.emit(listOf(without('p2', [{ ...lived('p2', 'scratch'), revision: '2' as DecimalU64 }]))));
      fireEvent.click(confirm, { detail: 1 });
      expect(panelPort.actions).toEqual([]);
    });

    it('a same-ID scratch replacement received before the next render is not closed', async () => {
      const { panelPort } = await asking('p1');
      const confirm = button('Close and delete');
      outsideAct(() => panelPort.emit(listOf(without('p1', [{ ...lived('p1', 'scratch'), revision: '2' as DecimalU64 }]))));
      fireEvent.click(confirm, { detail: 1 });
      expect(panelPort.actions).toEqual([]);
    });

    it('a layout that turned read-only before the next render is not closed to', async () => {
      const { panelPort, layoutPort } = await asking('p2');
      const confirm = button('Close');
      outsideAct(() => layoutPort.push(HOST_A, { ...layoutOf(tiles(2)), layoutRevision: '2' as DecimalU64, readOnly: true }));
      fireEvent.click(confirm, { detail: 1 });
      expect(panelPort.actions).toEqual([]);
    });

    it('the persistent question is dropped when the layout goes offline', async () => {
      const { panelPort, layoutPort } = await asking('p2');
      act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
      await waitFor(gone);
      expect(panelPort.actions).toEqual([]);
    });

    it('the persistent question is dropped when the layout turns read-only', async () => {
      const { panelPort, layoutPort } = await asking('p2');
      act(() => layoutPort.push(HOST_A, { ...layoutOf(tiles(2)), layoutRevision: '2' as DecimalU64, readOnly: true }));
      await waitFor(gone);
      expect(panelPort.actions).toEqual([]);
    });

    it('the persistent question is dropped when another space is selected', async () => {
      const { panelPort } = await asking('p2');
      // Hidden from assistive technology while the question is open.
      fireEvent.click(screen.getByRole('button', { name: /^beta/, hidden: true }));
      await waitFor(gone);
      expect(panelPort.actions).toEqual([]);
    });
  });

  describe('reopening a closed panel', () => {
    const closed: ClosedPanel[] = [{ id: 'old', title: 'Old diagram', renderer: 'mermaid' }];
    const withClosed = (panelPort: MemoryPanelPort) => act(() => panelPort.emit(listOf(all(), closed)));
    // The daemon appends a placed panel and makes it the tile's active one.
    const inT2 = (active: string, ...panels: string[]): LayoutNode => ({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['p1', 'p2', 'ghost'], active: 'p1' },
      b: { type: 'tile', id: 't2', panels: ['p4', ...panels], active },
    });
    const reopen = async () => {
      openPalette();
      choose('Old diagram', 'closed');
      await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull());
    };

    it('a closed panel entry sends reopen_panel with the focused tile', async () => {
      const { panelPort } = await setup();
      withClosed(panelPort);
      fireEvent.click(document.querySelector('[data-tile-id="t2"] .tile-body') as HTMLElement);
      await reopen();
      expect(panelPort.actions.map((a) => [a.kind, a.hostId, a.space, a.panel, a.tile])).toEqual([
        ['reopen', HOST_A, PATH, 'old', 't2'],
      ]);
    });

    it("a closed panel isn't offered while the layout is read-only", async () => {
      const { panelPort, layoutPort } = await setup(twoTiles);
      withClosed(panelPort);
      act(() => layoutPort.push(HOST_A, { ...layoutOf(twoTiles), layoutRevision: '2' as DecimalU64, readOnly: true }));
      await waitFor(() => expect((button('Close panel p4') as HTMLButtonElement).disabled).toBe(true));
      openPalette();
      expect(screen.queryByRole('option', { name: /Old diagram/ })).toBeNull();
    });

    it("a refused reopen shows Couldn't reopen <label>", async () => {
      const { panelPort } = await setup();
      withClosed(panelPort);
      await reopen();
      await act(async () =>
        panelPort.actions[0]?.reject(new PanelRequestError('invalid_request', '.workspace/panels/old/panel.json is missing')),
      );
      expect((await screen.findByText("Couldn't reopen Old diagram: .workspace/panels/old/panel.json is missing")).getAttribute('role')).toBe('alert');
    });

    it("a reopened panel's tile takes the focus", async () => {
      const { panelPort, layoutPort } = await setup();
      withClosed(panelPort);
      expect(focused()).toBe('t1');
      await reopen();
      await act(async () => panelPort.actions[0]?.resolve());
      expect(focused()).toBe('t1');
      act(() => layoutPort.push(HOST_A, { ...layoutOf(inT2('old', 'old')), layoutRevision: '2' as DecimalU64 }, '2' as DecimalU64));
      await waitFor(() => expect(focused()).toBe('t2'));
      expect(selectedTab('t2')).toBe('old');
    });

    it("a reopened panel's tile takes the focus when the layout arrived before the reply", async () => {
      const { panelPort, layoutPort } = await setup();
      withClosed(panelPort);
      await reopen();
      act(() => layoutPort.push(HOST_A, { ...layoutOf(inT2('old', 'old')), layoutRevision: '2' as DecimalU64 }, '2' as DecimalU64));
      await waitFor(() => expect(focused()).toBe('t2'));
      await act(async () => panelPort.actions[0]?.resolve());
      expect(focused()).toBe('t2');
      expect(selectedTab('t2')).toBe('old');
    });

    it('a reopened panel already in a tile is shown and focused', async () => {
      const { panelPort } = await setup(inT2('p4', 'old'));
      withClosed(panelPort);
      expect(focused()).toBe('t1');
      expect(selectedTab('t2')).toBe('p4');
      await reopen();
      await act(async () => panelPort.actions[0]?.resolve());
      await waitFor(() => expect(focused()).toBe('t2'));
      expect(selectedTab('t2')).toBe('old');
    });
  });
});

describe('App records modal and approval', () => {
  const records = (id: string, revision = '1'): PanelSummary => ({
    id,
    title: `Findings ${id}`,
    renderer: 'records',
    revision: revision as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: { type: 'agent', slot: null },
    lifetime: 'scratch',
    plugin: null,
  });
  const recordsContent = (id: string, revision = '1'): PanelContent => ({
    space: PATH,
    id,
    revision: revision as DecimalU64,
    renderer: 'records',
    source: '',
    state: 'validated',
    error: null,
    descriptor: parseDescriptor({ record_type: 'combine/log@1' }),
    result: parseResult({ type: 'combine/log@1', records: [{ at: '10:00:00', title: 't', level: 'info', text: 'hello' }] }),
  });
  const emitList = (panelPort: MemoryPanelPort, panels: PanelSummary[]) =>
    act(() =>
      panelPort.emit({
        kind: 'list', nativeSession: panelPort.nativeSession,
        hostId: HOST_A,
        request: panelPort.watchRequest,
        list: { space: PATH, panels, closedPanels: [], skipped: [], error: null },
      }),
    );

  const modalRoot: LayoutNode = {
    type: 'split',
    dir: 'h',
    ratio: 0.5,
    a: { type: 'tile', id: 't1', panels: ['p0'], active: 'p0' },
    b: { type: 'tile', id: 't2', panels: [], active: null },
  };

  async function setup(popups?: PopupBoxes) {
    const panelPort = new MemoryPanelPort();
    panelPort.autoAnswer((panel) => (panel === 'p0' ? content('p0') : recordsContent(panel, '3')));
    const hostsPort = hostsPortOf();
    const layoutPort = await mount(panelPort, hostsPort, popups);
    act(() => layoutPort.push(HOST_A, layoutOf(modalRoot)));
    return { panelPort, layoutPort, hostsPort };
  }
  const base = (): PanelSummary => ({ ...summary('p0'), lifetime: 'persistent' });
  const dialog = () => screen.getByRole('dialog');

  it('opens a scratch records panel that no tile holds in the modal, newest first', async () => {
    const { panelPort } = await setup();
    emitList(panelPort, [base(), records('a')]);
    await waitFor(() => expect(dialog().textContent).toContain('Findings a'));
    emitList(panelPort, [base(), records('a'), records('b')]);
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Findings b' })).toBeTruthy());
    expect(screen.getByText('1 more waiting')).toBeTruthy();
    await waitFor(() => expect(dialog().querySelector('[data-view-state="current"]')).not.toBeNull());
    expect(dialog().textContent).toContain('hello');
  });

  it('opens where the user left the popup, and not where the detail popup was', async () => {
    const detail = { left: 500, top: 300, width: 400, height: 300 };
    const { panelPort } = await setup({ detail, records: { left: 40, top: 60, width: 640, height: 420 } });
    emitList(panelPort, [base(), records('a')]);
    await waitFor(() => expect(dialog().style.cssText).toContain('left: 40px; top: 60px; width: 640px; height: 420px'));
  });

  it('modal_close_sends_the_revision_shown', async () => {
    const { panelPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog().querySelector('[data-view-state="current"]')).not.toBeNull());
    fireEvent.click(screen.getByRole('button', { name: 'Close' }), { detail: 1 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(panelPort.actions.map((a) => [a.kind, a.panel, a.revision])).toEqual([['close', 'a', '3']]);
    await act(async () => panelPort.actions[0]?.resolve());
    emitList(panelPort, [base()]);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('modal_pin_places_the_panel_in_the_focused_tile', async () => {
    const { panelPort, layoutPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id')).toBe('t1');
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    expect(panelPort.actions.map((a) => [a.kind, a.panel])).toEqual([['pin', 'a']]);
    await act(async () => panelPort.actions[0]?.resolve());
    await waitFor(() =>
      expect(
        layoutPort.calls.filter((call) => call.kind === 'mutate').flatMap((call) => (call.kind === 'mutate' ? call.ops : [])),
      ).toEqual([{ op: 'add_panel', panel: 'a', tile: 't1' }]),
    );
  });

  it('modal_pin_places_the_panel_and_changes_nothing_in_sight_after_a_newer_press', async () => {
    for (const moved of [false, true]) {
      const { panelPort, layoutPort } = await setup();
      const current = () => document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
      const front = () => [...document.querySelectorAll('.tile [role="tab"][aria-selected="true"]')].map((tab) => tab.textContent);
      const pressIn = (id: string) => {
        const body = document.querySelector(`[data-tile-id="${id}"] .tile-body`) as HTMLElement;
        fireEvent.mouseDown(body, { detail: 1 });
        fireEvent.click(body, { detail: 1 });
      };
      pressIn('t2');
      const before = front();
      emitList(panelPort, [base(), records('a', '3')]);
      await waitFor(() => expect(dialog()).toBeTruthy());
      fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
      if (moved) pressIn('t1');
      await act(async () => panelPort.actions[0]?.resolve());
      const op = layoutPort.calls.flatMap((call) => (call.kind === 'mutate' ? call.ops : []))[0];
      const at = moved ? 't1' : 't2';
      expect(op).toEqual({ op: 'add_panel', panel: 'a', tile: at });
      const held = modalRoot as Extract<LayoutNode, { type: 'split' }>;
      const add = (node: LayoutNode): LayoutNode =>
        (node.type === 'tile' && node.id === at ? { ...node, panels: [...node.panels, 'a'], active: 'a' } : node);
      act(() => layoutPort.push(HOST_A, { ...layoutOf({ ...held, a: add(held.a), b: add(held.b) }), layoutRevision: '2' as DecimalU64 }));
      await act(async () => {});
      expect(current()).toBe(at);
      if (moved) expect(front()).toEqual(before);
      else expect(front()).not.toEqual(before);
      cleanup();
    }
  });

  it('modal_pin_that_is_refused_leaves_nothing_for_another_window_to_set_off', async () => {
    const { panelPort, layoutPort } = await setup();
    const current = () => document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError('invalid_request', 'no')));
    expect(current()).toBe('t1');
    const held = modalRoot as Extract<LayoutNode, { type: 'split' }>;
    act(() => layoutPort.push(HOST_A, {
      ...layoutOf({ ...held, b: { type: 'tile', id: 't2', panels: ['a'], active: 'a' } }), layoutRevision: '2' as DecimalU64,
    }));
    await act(async () => {});
    expect(current()).toBe('t1');
  });

  it('the modal opening leaves the focus where it was, and typed Enter or Space does nothing to it', async () => {
    const { panelPort } = await setup();
    const input = document.createElement('textarea');
    document.body.append(input);
    input.focus();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(document.activeElement).toBe(input);
    for (const key of ['Enter', ' ']) {
      fireEvent.keyDown(input, { key });
      fireEvent.keyUp(input, { key });
    }
    expect(document.activeElement).toBe(input);
    expect(panelPort.actions).toEqual([]);
    expect(dialog()).toBeTruthy();
    // Cmd+K doesn't open the palette over the modal: it moves the focus into the modal.
    fireEvent.keyDown(input, { key: 'k', metaKey: true });
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    expect(document.activeElement).toBe(dialog());
    input.remove();
  });

  it('the modal is not drawn while the host is offline, and comes back on reconnect', async () => {
    const { panelPort, layoutPort, hostsPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    act(() => {
      layoutPort.emit({ kind: 'disconnected', hostId: HOST_A });
      panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A });
      hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 });
    });
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(document.querySelector('.records-modal-backdrop')).toBeNull();
    // Nothing blocks the palette any more.
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(screen.getByRole('dialog', { name: 'Command palette' })).not.toBeNull();
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    act(() => hostsPort.setConnection('mac', { kind: 'connected' }));
    await waitFor(() => expect(layoutPort.calls.filter((c) => c.kind === 'watch')).toHaveLength(2));
    expect(screen.queryByRole('dialog')).toBeNull();
    act(() => layoutPort.push(HOST_A, { ...layoutOf(modalRoot), layoutRevision: '2' as DecimalU64 }));
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Findings a' })).toBeTruthy());
    expect(panelPort.actions).toEqual([]);
  });

  it('the modal is not drawn over an offline layout while the host still reads connected', async () => {
    const { panelPort, layoutPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('in a read-only layout, Close works and Pin is disabled with the reason', async () => {
    const { panelPort, layoutPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog().querySelector('[data-view-state="current"]')).not.toBeNull());
    act(() => layoutPort.push(HOST_A, { ...layoutOf(modalRoot), layoutRevision: '2' as DecimalU64, readOnly: true }));
    await waitFor(() => expect((screen.getByRole('button', { name: 'Pin' }) as HTMLButtonElement).disabled).toBe(true));
    const pin = screen.getByRole('button', { name: 'Pin' }) as HTMLButtonElement;
    expect(pin.title).toBe('This layout is read-only');
    expect(within(dialog()).getByText('This layout is read-only')).toBeTruthy();
    fireEvent.click(pin);
    expect(panelPort.actions).toEqual([]);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(panelPort.actions.map((a) => [a.kind, a.panel, a.revision])).toEqual([['close', 'a', '3']]);
    await act(async () => panelPort.actions[0]?.resolve());
    emitList(panelPort, [base()]);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(layoutPort.calls.filter((call) => call.kind === 'mutate')).toEqual([]);
  });

  it('a failed pin shows its error and places nothing', async () => {
    const { panelPort, layoutPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError('pin_failed', 'disk full')));
    // In the modal, not on the tiles' error line behind it.
    const alert = await within(dialog()).findByText("Couldn't pin Findings a: disk full");
    expect(alert.getAttribute('role')).toBe('alert');
    expect(screen.getAllByText("Couldn't pin Findings a: disk full")).toHaveLength(1);
    expect(layoutPort.calls.filter((call) => call.kind === 'mutate')).toEqual([]);
  });

  it('a panel made again under the same ID starts without the old error', async () => {
    const { panelPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError(null, 'refused')));
    expect(await within(dialog()).findByRole('alert')).toBeTruthy();
    emitList(panelPort, [base()]);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    emitList(panelPort, [base(), records('a', '9')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(within(dialog()).queryByRole('alert')).toBeNull();
  });

  it('a pin that fails after the panel turned persistent and back shows its error', async () => {
    const { panelPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    // The daemon publishes the pin before its write lands, then rolls the same panel back.
    emitList(panelPort, [base(), { ...records('a', '3'), lifetime: 'persistent' }]);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError('pin_conflict', 'a file is in the way')));
    const alert = await within(dialog()).findByText("Couldn't pin Findings a: a file is in the way");
    expect(alert.getAttribute('role')).toBe('alert');
  });

  it('a late failure for a panel that has gone is dropped', async () => {
    const { panelPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    emitList(panelPort, [base()]);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    emitList(panelPort, [base(), records('a', '9')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError(null, 'late')));
    expect(within(dialog()).queryByRole('alert')).toBeNull();
    expect(screen.queryByText(/: late$/)).toBeNull();
  });

  it('a failed close shows its error in the modal, and the next try clears it', async () => {
    const { panelPort } = await setup();
    emitList(panelPort, [base(), records('a', '3')]);
    await waitFor(() => expect(dialog()).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    await act(async () => panelPort.actions[0]?.reject(new PanelRequestError(null, 'No reply from the host within 30 s.')));
    const alert = await within(dialog()).findByText("Couldn't close Findings a: No reply from the host within 30 s.");
    expect(alert.getAttribute('role')).toBe('alert');
    expect(screen.getAllByRole('alert')).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(within(dialog()).queryByRole('alert')).toBeNull();
    await act(async () => panelPort.actions[1]?.resolve());
    emitList(panelPort, [base()]);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('Review and approve opens the sheet, which approves the hash it shows', async () => {
    const panelPort = new MemoryPanelPort();
    const layoutPort = await mount(panelPort);
    act(() =>
      layoutPort.push(
        HOST_A,
        layoutOf({ type: 'tile', id: 't1', panels: ['plug'], active: 'plug' }),
      ),
    );
    const untrusted: PanelSummary = {
      ...records('plug'),
      lifetime: 'persistent',
      state: 'untrusted',
      plugin: { reference: 'jira@1/log', kind: null, refresh: null, manifestHash: 'h', announcement: null },
    };
    emitList(panelPort, [untrusted]);
    expect(screen.queryByRole('dialog')).toBeNull();
    fireEvent.click(await screen.findByRole('button', { name: 'Review and approve' }));
    expect(screen.getByText('Reading what this panel would run…')).toBeTruthy();
    expect(panelPort.manifestSends.map((m) => [m.hostId, m.space, m.panel])).toEqual([[HOST_A, PATH, 'plug']]);
    expect(screen.getByRole('heading', { name: 'Approve “Findings plug”?' })).toBeTruthy();
    const hash = 'ef'.repeat(32);
    act(() =>
      panelPort.manifestSends[0]?.resolve({
        space: PATH,
        panel: 'plug',
        manifestHash: hash,
        approved: false,
        manifest: JSON.stringify({
          capabilities: { cli: [], mcp: [] },
          kind: null,
          paging: null,
          panel_type: 'log',
          params: {},
          plugin: { hash: 'cc'.repeat(32), name: 'jira', release: '1.0.0', scope: 'host' },
          reads: [],
          settings: {},
          space: PATH,
          version: 2,
        }),
        params: [],
        unapprovedSettings: [],
        also: [],
        everySpace: false,
      }),
    );
    fireEvent.click(await screen.findByRole('button', { name: 'Approve' }));
    expect(panelPort.actions.map((a) => [a.kind, a.panel, a.manifestHash])).toEqual([['approve', 'plug', hash]]);
    await act(async () => panelPort.actions[0]?.resolve());
    await waitFor(() => expect(screen.queryByRole('dialog', { name: /^Approve / })).toBeNull());
  });
});
