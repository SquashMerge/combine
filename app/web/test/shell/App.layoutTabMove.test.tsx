import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { flushSync } from 'react-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { BackendView, HostsSnapshot } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot, LayoutTab } from '../../src/model/layout';
import type { DetailView, PanelResultContent, PanelSummary } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { terminalTabId } from '../../src/model/terminalTabs';
import { HOLD_BAR_MS, HOLD_SWITCH_MS } from '../../src/model/tileDrop';
import '../../src/renderers/records/render';
import { App } from '../../src/shell/App';
import { SCROLL_REPEAT_MS } from '../../src/shell/useLayoutTabDrag';
import { applyLayoutOps } from '../support/applyLayoutOps';
import { parseRules, srcRoot } from '../support/css';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { holdDetailActivations, MemoryPanelPort, type HeldDetail } from '../support/memoryPanelPort';
import {
  MemoryTerminalPort,
  attachedEvent,
  cursor,
  ownershipEvent,
  startedEvent,
} from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
import { FakeResizeObserver, installTerminalDom } from '../support/terminalDom';

const ALPHA = '/src/alpha';
const INSTANCE = 'core-a';
const BACKEND: BackendView = { id: 'herdr-core', instance: INSTANCE };

const pin = (id: string): string => {
  const tab = terminalTabId(INSTANCE, id as TermId);
  if (tab === null) throw new Error('no tab ID');
  return tab;
};

const hostsOf = (): HostsSnapshot =>
  snapshot([host('mac', HOST_A, { kind: 'connected' }, [
    space(HOST_A, ALPHA, [terminal('term-1', 'build', 'make', 'running')]),
  ], BACKEND)], '1');

const tile = (id: string, panels: string[] = []): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });
const layoutTab = (id: string, root: LayoutNode, name: string | null = null): LayoutTab => ({ id, name, root });

const MAIN = layoutTab('main', split(tile('t1', ['p1', 'p4']), tile('t2', ['p2'])));
const REVIEW = layoutTab('lt-1', split(tile('r1', ['p3']), tile('r2')), 'Review');
const TWO = [MAIN, REVIEW];

const layoutOf = (tabs: LayoutTab[], revision = '1'): LayoutSnapshot => ({
  space: ALPHA, layoutRevision: revision as DecimalU64, tabs, readOnly: false, error: null, dropped: null,
});

function summary(id: string): PanelSummary {
  return {
    id, title: id, renderer: 'markdown', revision: '1' as DecimalU64, state: 'validated', error: null,
    createdBy: { type: 'agent', slot: null }, lifetime: 'persistent',
  };
}

const PANELS = ['p1', 'p2', 'p3', 'p4'].map(summary);

/** The focus is kept on `t1`, and on `r2` in the hidden tab. */
const stored = (): ClientState => ({
  ...defaultClientState(),
  lastSpace: { spaceId: ALPHA, selectedAtMs: '5' as DecimalU64 },
  spaces: { [ALPHA]: { ...emptySpaceState(ALPHA), focusedTile: 't1', tabFocus: { 'lt-1': 'r2' }, shownTab: 'main' } },
});

async function mountApp({
  tabs = TWO,
  panels = new MemoryPanelPort(),
  summaries = PANELS,
}: { tabs?: LayoutTab[]; panels?: MemoryPanelPort; summaries?: PanelSummary[] } = {}) {
  panels.autoAnswer((panel) => ({
    space: ALPHA, id: panel, revision: '1' as DecimalU64, renderer: 'markdown', source: `# ${panel}`, state: 'validated',
    error: null,
  }));
  const hostsPort = new MemoryHostsPort(hostsOf());
  const layoutPort = new MemoryLayoutPort();
  const terminalPort = new MemoryTerminalPort();
  const clientStatePort = new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, stored()]]));
  let watch = null as DecimalU64 | null;
  layoutPort.onWatch = (_host, _space, request) => {
    watch = request;
  };
  render(
    <App
      port={hostsPort}
      clientStatePort={clientStatePort}
      layoutPort={layoutPort}
      terminalPort={terminalPort}
      panelPort={panels}
      createAdapter={fakeXtermFactory().factory}
      newTileId={() => 't-new'}
      now={() => 9}
    />,
  );
  await waitFor(() => expect(layoutPort.listenerCount()).toBe(1));
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panels.listenerCount()).toBe(1));
  act(() => layoutPort.push(HOST_A, layoutOf(tabs)));
  act(() => panels.emit({
    kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: watch,
    list: { space: ALPHA, panels: summaries, closedPanels: [], skipped: [], error: null },
  }));
  await act(async () => {});
  return { hostsPort, layoutPort, terminalPort, clientStatePort, panels };
}

type Mounted = Awaited<ReturnType<typeof mountApp>>;
type Point = [number, number];

const rect = (left: number, top: number, width: number, height: number): DOMRect =>
  ({ left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) });

/** Labels 100 px apart in a strip at the top; under it tiles 400 px apart, a 40 px bar over a 300 px body. */
function geometry(this: Element): DOMRect {
  if (this.matches('.layout-tab-list')) return rect(0, 0, 400, 30);
  if (this.matches('[data-layout-tab]')) {
    const labels = [...document.querySelectorAll('[data-layout-tab]')];
    return rect(labels.indexOf(this) * 100, 0, 80, 30);
  }
  const held = this.closest('.tile');
  if (held === null) return rect(0, 0, 0, 0);
  const left = [...document.querySelectorAll('.tile')].indexOf(held) * 400;
  if (this.matches('.tile-bar')) return rect(left, 100, 400, 40);
  if (this.matches('.tile-body')) return rect(left, 140, 400, 300);
  if (this.matches('.tab-wrap')) {
    return rect(left + [...(this.parentElement?.children ?? [])].indexOf(this) * 80, 100, 80, 40);
  }
  return rect(left, 100, 400, 340);
}

const onLabel = (index: number): Point => [index * 100 + 40, 15];
const center = (index: number): Point => [index * 400 + 200, 290];
const NOWHERE: Point = [2000, 2000];

const at = ([clientX, clientY]: Point, buttons = 1) => ({ pointerId: 1, button: 0, buttons, clientX, clientY });
const panelTab = (name: string) => screen.getByRole('tab', { name });
const move = (to: Point) => act(() => void fireEvent.pointerMove(window, at(to)));
const wait = (ms: number) => act(() => void vi.advanceTimersByTime(ms));

/** Picks up the panel tab `name` and takes it to the point, with the clock stopped. */
function drag(name: string, to: Point): void {
  vi.useFakeTimers();
  const element = panelTab(name);
  fireEvent.pointerDown(element, at([40, 120]));
  move(to);
}

async function release(to: Point) {
  act(() => void fireEvent.pointerUp(window, at(to, 0)));
  await act(async () => {});
}

const mutations = (app: Mounted) => app.layoutPort.calls.flatMap((call) => (call.kind === 'mutate' ? [call.ops] : []));
const written = (app: Mounted) => app.clientStatePort.stored(HOST_A).spaces[ALPHA];
const drawnTiles = () => [...document.querySelectorAll('[data-tile-id]')].map((node) => node.getAttribute('data-tile-id'));
const preview = () => document.querySelector<HTMLElement>('.tile-drop-preview');
const shield = () => document.querySelector('.tile-drop-shield');

const addOf = (id: string) => document.querySelector<HTMLElement>(`[data-tile-id="${id}"] .tile-add`)!;

async function runCommand(label: string) {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const entry = within(screen.getByRole('listbox')).getAllByRole('option')
    .find((option) => option.querySelector('.label')?.textContent === label);
  if (entry === undefined) throw new Error(`no entry ${label}`);
  fireEvent.click(entry, { detail: 1 });
  await act(async () => {});
}

/** Picks up the tile's bar and takes it to the point, with the clock stopped. */
function dragTile(id: string, to: Point): void {
  vi.useFakeTimers();
  fireEvent.pointerDown(document.querySelector(`[data-tile-id="${id}"] .tile-bar`)!, at([390, 120]));
  move(to);
}

async function push(app: Mounted, tabs: LayoutTab[], revision = '2') {
  act(() => app.layoutPort.push(HOST_A, layoutOf(tabs, revision)));
  await act(async () => {});
}

/** The daemon's reply to the last change sent. */
async function reply(app: Mounted, tabs: LayoutTab[], revision = '2') {
  const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
  act(() => app.layoutPort.push(HOST_A, layoutOf(tabs, revision), String(request) as DecimalU64));
  await act(async () => {});
}

beforeEach(() => {
  installTerminalDom();
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(geometry);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('App layout tabs: a drop on a label', () => {
  it('lands in that tab\'s focused tile, leaves the shown tab and marks nothing', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    expect(preview()?.style.width).toBe('80px');
    expect(preview()?.getAttribute('data-zone')).toBe('label');
    await release(onLabel(1));
    const sent = mutations(app);
    expect(sent).toEqual([[{ op: 'move_panel', panel: 'p1', fromTile: 't1', toTile: 'r2', index: 0 }]]);
    await reply(app, applyLayoutOps(TWO, sent.flat()));
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(written(app)).toMatchObject({ shownTab: 'main', tabFocus: { 'lt-1': 'r2' } });
    expect(document.querySelector('.layout-tab-mark')).toBeNull();
    fireEvent.click(document.querySelector('[data-layout-tab="lt-1"]')!, { detail: 1 });
    await act(async () => {});
    expect(document.querySelector('[data-tile-id="r2"] [role="tab"][aria-selected="true"]')?.getAttribute('data-panel-id'))
      .toBe('p1');
  });

  it('is no drop on the label of the tab the panel is in', async () => {
    const app = await mountApp();
    drag('p1', onLabel(0));
    expect(preview()).toBeNull();
    await release(onLabel(0));
    expect(mutations(app)).toEqual([]);
  });

  it('takes nothing on a label the strip has scrolled out of view', async () => {
    const five = ['a', 'b', 'c'].map((id) => layoutTab('lt-' + id, tile('x' + id)));
    const app = await mountApp({ tabs: [...TWO, ...five] });
    drag('p1', onLabel(4));
    expect(preview()).toBeNull();
    wait(HOLD_SWITCH_MS * 2);
    expect(drawnTiles()).toEqual(['t1', 't2']);
    await release(onLabel(4));
    expect(mutations(app)).toEqual([]);
  });

  it('draws the box only as far as the strip shows the label', async () => {
    await mountApp();
    screen.getByRole('tablist', { name: 'Tabs of this space' }).getBoundingClientRect = () => rect(0, 0, 150, 30);
    drag('p1', onLabel(1));
    expect(preview()?.style.width).toBe('50px');
  });

  it('is no drop on the own tab\'s label for a panel of a tile that isn\'t focused', async () => {
    const app = await mountApp();
    drag('p2', onLabel(0));
    expect(preview()).toBeNull();
    await release(onLabel(0));
    expect(mutations(app)).toEqual([]);
  });

  it('leaves the tab the user went to since, and its focus, when the reply comes late', async () => {
    const third = layoutTab('lt-2', tile('n1'));
    const app = await mountApp({ tabs: [...TWO, third] });
    drag('p1', onLabel(1));
    await release(onLabel(1));
    vi.useRealTimers();
    fireEvent.click(document.querySelector('[data-layout-tab="lt-2"]')!, { detail: 1 });
    await act(async () => {});
    const focus = document.activeElement;
    await reply(app, applyLayoutOps([...TWO, third], mutations(app).flat()));
    expect(drawnTiles()).toEqual(['n1']);
    expect(document.activeElement).toBe(focus);
    expect(written(app)).toMatchObject({ shownTab: 'lt-2', tabFocus: { 'lt-1': 'r2' } });
  });

  it('says so, and sends nothing again, when the target tab closed before the move was taken', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    await release(onLabel(1));
    const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
    act(() => app.layoutPort.push(HOST_A, layoutOf([MAIN], '2')));
    act(() => app.layoutPort.emit({
      kind: 'error', hostId: HOST_A, request: String(request) as DecimalU64, code: 'stale_layout', message: 'stale',
    }));
    await act(async () => {});
    expect(mutations(app)).toHaveLength(1);
    expect(document.body.textContent).toContain("Layout changed elsewhere; your change wasn't applied.");
  });
});

describe('App layout tabs: a terminal its target tab already holds', () => {
  it('shows no box over that tab\'s label, which still switches when held', async () => {
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', [pin('term-1'), 'p1'])), layoutTab('lt-1', tile('r1', [pin('term-1')]))],
    });
    const terminalTab = within(document.querySelector('[data-tile-id="t1"]') as HTMLElement).getAllByRole('tab')[0]!;
    vi.useFakeTimers();
    fireEvent.pointerDown(terminalTab, at([40, 120]));
    move(onLabel(1));
    expect(shield()).not.toBeNull();
    expect(preview()).toBeNull();
    wait(HOLD_SWITCH_MS - 1);
    expect(preview()).toBeNull();
    wait(1);
    expect(drawnTiles()).toEqual(['r1']);
    await release(NOWHERE);
    expect(mutations(app)).toEqual([]);
  });
});

describe('App layout tabs: a tile drag over a strip arrow', () => {
  it('scrolls the strip and drops nothing there', async () => {
    const app = await mountApp();
    const list = screen.getByRole('tablist', { name: 'Tabs of this space' });
    Object.defineProperties(list, {
      clientWidth: { configurable: true, value: 200 },
      scrollWidth: { configurable: true, value: 600 },
      // jsdom has no scrolling.
      scrollLeft: { configurable: true, writable: true, value: 0 },
    });
    fireEvent.scroll(list);
    screen.getByRole('button', { name: 'Show later tabs' }).getBoundingClientRect = () => rect(600, 0, 40, 30);
    drag('p1', [620, 15]);
    expect(preview()).toBeNull();
    wait(SCROLL_REPEAT_MS);
    expect(list.scrollLeft).toBe(100);
    wait(SCROLL_REPEAT_MS);
    expect(list.scrollLeft).toBe(200);
    await release([620, 15]);
    wait(SCROLL_REPEAT_MS * 2);
    expect(list.scrollLeft).toBe(200);
    expect(mutations(app)).toEqual([]);
  });

  it('stops scrolling at Escape', async () => {
    await mountApp();
    const list = screen.getByRole('tablist', { name: 'Tabs of this space' });
    Object.defineProperties(list, {
      clientWidth: { configurable: true, value: 200 }, scrollWidth: { configurable: true, value: 900 },
      scrollLeft: { configurable: true, writable: true, value: 0 },
    });
    fireEvent.scroll(list);
    screen.getByRole('button', { name: 'Show later tabs' }).getBoundingClientRect = () => rect(600, 0, 40, 30);
    drag('p1', [620, 15]);
    wait(SCROLL_REPEAT_MS);
    expect(list.scrollLeft).toBe(100);
    act(() => void fireEvent.keyDown(window, { key: 'Escape' }));
    wait(SCROLL_REPEAT_MS * 3);
    expect(list.scrollLeft).toBe(100);
  });
});

describe('App layout tabs: the move picker', () => {
  it('gives the focus to the + of the shown tab\'s focused tile', async () => {
    const app = await mountApp();
    act(() => addOf('t1').focus());
    await runCommand('Move panel to…');
    fireEvent.click(document.querySelector('[data-picker-option="r1:Into this tile"]')!);
    await act(async () => {});
    const sent = mutations(app);
    expect(sent).toEqual([[{ op: 'move_panel', panel: 'p1', fromTile: 't1', toTile: 'r1', index: 1 }]]);
    await reply(app, applyLayoutOps(TWO, sent.flat()));
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(document.activeElement).toBe(addOf('t1'));
  });

  it('closes once its tile is in a hidden tab', async () => {
    const app = await mountApp();
    act(() => addOf('t1').focus());
    await runCommand('Move panel to…');
    expect(screen.queryByRole('dialog')).not.toBeNull();
    const gone = layoutTab('main', tile('t2', ['p2']));
    await push(app, [gone, layoutTab('lt-1', split(tile('r1', ['p3']), tile('t1', ['p1', 'p4'])), 'Review')]);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('lists the shown tab\'s tiles first, each under its own heading', async () => {
    await mountApp();
    fireEvent.click(document.querySelector('[data-layout-tab="lt-1"]')!, { detail: 1 });
    await act(async () => {});
    fireEvent.click(document.querySelector('[data-tile-id="r1"] .tile-body')!);
    fireEvent.pointerDown(document.querySelector('[data-tile-id="r1"] .tile-body')!);
    act(() => addOf('r1').focus());
    await runCommand('Move panel to…');
    const ids = screen.getAllByRole('group').map((g) => g.getAttribute('aria-labelledby')!);
    expect(new Set(ids).size).toBe(ids.length);
    expect(ids.map((id) => document.getElementById(id)?.textContent)[0]).toMatch(/^Review, tile 1: p3/);
    expect(ids).toHaveLength(4);
  });

  it('opens for a tab\'s only panel, which another tab can take', async () => {
    await mountApp({ tabs: [layoutTab('main', tile('t1', ['p1'])), REVIEW] });
    await runCommand('Move panel to…');
    expect(screen.queryByRole('dialog')).not.toBeNull();
  });

  it('opens for a tab\'s only tile, which another tab can take', async () => {
    await mountApp({ tabs: [layoutTab('main', tile('t1', ['p1'])), REVIEW] });
    await runCommand('Move tile to…');
    expect(screen.queryByRole('dialog')).not.toBeNull();
  });
});

describe('App layout tabs: holding a drag over a label', () => {
  it('shows the bar, then switches, and drops exactly in the new tab', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    wait(HOLD_BAR_MS - 1);
    expect(preview()?.hasAttribute('data-holding')).toBe(false);
    wait(1);
    expect(preview()?.getAttribute('data-holding')).toBe('true');
    expect(drawnTiles()).toEqual(['t1', 't2']);
    wait(HOLD_SWITCH_MS - HOLD_BAR_MS);
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(shield()).not.toBeNull();
    move(center(0));
    await release(center(0));
    expect(mutations(app)).toEqual([[{ op: 'move_panel', panel: 'p1', fromTile: 't1', toTile: 'r1', index: 1 }]]);
  });

  it('starts the wait anew once the drag leaves the label', async () => {
    await mountApp();
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS - 100);
    move(NOWHERE);
    move(onLabel(1));
    wait(HOLD_SWITCH_MS - 1);
    expect(drawnTiles()).toEqual(['t1', 't2']);
    wait(1);
    expect(drawnTiles()).toEqual(['r1', 'r2']);
  });

  it('switches back over the source\'s own tab, which takes no drop', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS);
    move(onLabel(0));
    wait(HOLD_SWITCH_MS);
    expect(drawnTiles()).toEqual(['t1', 't2']);
    await release(onLabel(0));
    expect(mutations(app)).toEqual([]);
  });

  it.each([
    ['Escape', () => fireEvent.keyDown(window, { key: 'Escape' })],
    ['the window losing the focus', () => fireEvent.blur(window)],
  ])('%s after the switch ends the drag and leaves the new tab shown', async (_name, end) => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS);
    act(() => void end());
    expect(shield()).toBeNull();
    move(center(0));
    await release(center(0));
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(mutations(app)).toEqual([]);
  });

  it.each([
    ['the drop', () => void fireEvent.pointerUp(window, at(NOWHERE, 0))],
    ['Escape', () => void fireEvent.keyDown(window, { key: 'Escape' })],
  ])('never switches after %s', async (_name, end) => {
    await mountApp();
    drag('p1', onLabel(1));
    act(end);
    wait(HOLD_SWITCH_MS * 2);
    expect(drawnTiles()).toEqual(['t1', 't2']);
  });

  it('moves no focus and takes no input', async () => {
    const app = await mountApp({ tabs: [MAIN, layoutTab('lt-1', tile('r2', [pin('term-1')]))] });
    const input = document.createElement('input');
    document.body.append(input);
    act(() => input.focus());
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS);
    vi.useRealTimers();
    await waitFor(() => expect(app.terminalPort.streams).toHaveLength(1));
    const stream = app.terminalPort.streams[0]!;
    act(() => {
      for (const view of document.querySelectorAll('.terminal-view')) FakeResizeObserver.resize(view, 800, 340);
      stream.emit(attachedEvent(1, 7));
      stream.emit(ownershipEvent(7, 4, 99));
      stream.emit(startedEvent(cursor(7, 1, 0)));
    });
    await act(async () => {});
    expect(stream.sent.filter((command) => command.op === 'requestOwnership')).toEqual([]);
    expect(document.activeElement).toBe(input);
    input.remove();
  });

  it('leaves the focus nowhere when the pressed panel tab goes with its tab', async () => {
    await mountApp();
    act(() => panelTab('p1').focus());
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS);
    await act(async () => {});
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(document.activeElement).toBe(document.body);
  });

  it('moves the pointer capture to the layout at the switch', async () => {
    const captured: string[] = [];
    Object.assign(HTMLElement.prototype, {
      setPointerCapture(this: HTMLElement) { captured.push(this.tagName); }, releasePointerCapture() {},
    });
    try {
      await mountApp();
      drag('p1', onLabel(1)); wait(HOLD_SWITCH_MS);
      expect(captured).toEqual(['BUTTON', 'MAIN']);
    } finally {
      delete (HTMLElement.prototype as Partial<HTMLElement>).setPointerCapture;
      delete (HTMLElement.prototype as Partial<HTMLElement>).releasePointerCapture;
    }
  });

  it('boxes and bars the label of the source\'s own tab while it is hidden', async () => {
    await mountApp();
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS);
    move(onLabel(0));
    expect(preview()?.getAttribute('data-zone')).toBe('label');
    wait(HOLD_BAR_MS);
    expect(preview()?.getAttribute('data-holding')).toBe('true');
  });

  it('drops a whole tile held through a switch in the new tab', async () => {
    const app = await mountApp();
    dragTile('t1', onLabel(1));
    wait(HOLD_SWITCH_MS);
    move(center(0));
    await release(center(0));
    expect(mutations(app)[0]?.at(-1)).toEqual({ op: 'close_tile', tile: 't1' });
    expect(mutations(app)[0]?.[0]).toMatchObject({ toTile: 'r1' });
  });
});

describe('App layout tabs: a drag whose layout goes', () => {
  it('ends when another window closes the shown tab', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    await push(app, [REVIEW]);
    expect(shield()).toBeNull();
    wait(HOLD_SWITCH_MS * 2);
    move(center(0));
    await release(center(0));
    expect(mutations(app)).toEqual([]);
  });

  it('ends when the host goes offline', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    act(() => app.hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
    act(() => app.layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await act(async () => {});
    expect(shield()).toBeNull();
    wait(HOLD_SWITCH_MS * 2);
    await release(onLabel(1));
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(mutations(app)).toEqual([]);
  });

  it('sends nothing, and says so, once the panel it drags has left its tile', async () => {
    const app = await mountApp();
    drag('p1', center(1));
    const without = layoutTab('main', split(tile('t1', ['p4']), tile('t2', ['p2'])));
    await push(app, [without, REVIEW]);
    await release(center(1));
    expect(mutations(app)).toEqual([]);
    expect(document.body.textContent).toContain("Layout changed elsewhere; your change wasn't applied.");
  });

  it('goes on at a tab shortcut, which steps nothing', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS);
    // A browser lets React redraw between two listeners of one key; jsdom doesn't by itself.
    const redraw = () => flushSync(() => {});
    window.addEventListener('keydown', redraw, true);
    for (const [key, code] of [['{', 'BracketLeft'], ['}', 'BracketRight']] as const) {
      expect(fireEvent.keyDown(document.body, { key, code, metaKey: true, shiftKey: true })).toBe(false);
      await act(async () => {});
      expect(shield()).not.toBeNull();
      expect(drawnTiles()).toEqual(['r1', 'r2']);
    }
    window.removeEventListener('keydown', redraw, true);
    move(center(0));
    await release(center(0));
    expect(mutations(app)).toHaveLength(1);
  });

  it('sends nothing, and says so, once the source left its tile during a hold', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS);
    await push(app, [layoutTab('main', split(tile('t1', ['p4']), tile('t2', ['p2', 'p1']))), REVIEW]);
    move(center(0));
    await release(center(0));
    expect(mutations(app)).toEqual([]);
    expect(document.body.textContent).toContain("Layout changed elsewhere; your change wasn't applied.");
  });
});

describe('App layout tabs: a label that changes under the drag', () => {
  it('takes nothing where the label was, once its tab has gone', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    wait(HOLD_BAR_MS);
    await push(app, [MAIN]);
    expect(preview()).toBeNull();
    wait(HOLD_SWITCH_MS * 2);
    await release(onLabel(1));
    expect(mutations(app)).toEqual([]);
    expect(drawnTiles()).toEqual(['t1', 't2']);
  });

  it('drops into the tab\'s remaining tile once its focused one has gone', async () => {
    const app = await mountApp();
    drag('p1', onLabel(1));
    await push(app, [MAIN, layoutTab('lt-1', tile('r1', ['p3']), 'Review')]);
    await release(onLabel(1));
    expect(mutations(app)).toEqual([[{ op: 'move_panel', panel: 'p1', fromTile: 't1', toTile: 'r1', index: 1 }]]);
  });

  it('drops into the tab now under the pointer, and switches to neither early', async () => {
    const app = await mountApp({ tabs: [MAIN, REVIEW, layoutTab('lt-2', tile('n1'))] });
    drag('p1', onLabel(1));
    wait(HOLD_SWITCH_MS - 10);
    await push(app, [MAIN, layoutTab('lt-2', tile('n1')), REVIEW]);
    wait(20);
    expect(drawnTiles()).toEqual(['t1', 't2']);
    await release(onLabel(1));
    expect(mutations(app)).toEqual([[{ op: 'move_panel', panel: 'p1', fromTile: 't1', toTile: 'n1', index: 0 }]]);
  });
});

describe('App layout tabs: a whole tile on a label', () => {
  it('moves every panel to that tab\'s focused tile and closes its own', async () => {
    const app = await mountApp();
    dragTile('t1', onLabel(1));
    await release(onLabel(1));
    expect(mutations(app)).toEqual([[
      { op: 'move_panel', panel: 'p1', fromTile: 't1', toTile: 'r2', index: 0 },
      { op: 'move_panel', panel: 'p4', fromTile: 't1', toTile: 'r2', index: 1 },
      { op: 'set_active', tile: 'r2', panel: 'p1' }, { op: 'close_tile', tile: 't1' },
    ]]);
  });

  it('leaves a tab\'s only tile in place, empty', async () => {
    const only = [layoutTab('main', tile('t1', ['p1'])), REVIEW];
    const app = await mountApp({ tabs: only });
    dragTile('t1', onLabel(1));
    await release(onLabel(1));
    expect(mutations(app)).toEqual([[{ op: 'move_panel', panel: 'p1', fromTile: 't1', toTile: 'r2', index: 0 }]]);
    await reply(app, applyLayoutOps(only, mutations(app).flat()));
    expect(drawnTiles()).toEqual(['t1']);
  });
});

describe('App layout tabs: the box over a label', () => {
  const declared = (selector: string) =>
    parseRules(readFileSync(resolve(srcRoot, 'shell/shell.css'), 'utf8'))
      .find((rule) => rule.selector === selector)?.declarations;

  it('is an outline only, so the name shows', () => {
    expect(declared('.tile-drop-preview[data-zone="label"]')).toMatchObject({ background: 'transparent' });
  });

  it('holds a bar once a switch is coming', () => {
    expect(declared('.tile-drop-preview[data-holding="true"]::after')).toMatchObject({ height: '4px', background: 'var(--lavender)' });
  });
});

describe('App layout tabs: a popup pending at a hold switch', () => {
  const HASH = 'ab'.repeat(32);
  const kind = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../../../crates/combined/src/core/kinds/issue-list.json'), 'utf8',
  )) as JsonObject;
  const record = {
    title: 'Zebra issue', url: 'https://github.com/other/repo/issues/7',
    ref: { backend: 'github', site: 'github.com', scope: 'other/repo', id: '7' },
    state: 'open', assignees: [], labels: [], updated_at: '2026-01-01T00:00:00Z',
  };
  const listPanel: PanelSummary = {
    ...summary('a'), renderer: 'records',
    plugin: {
      reference: 'a@1/list', kind: { id: 'a/list', hash: HASH }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null },
      announcement: {
        resultId: '10' as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
        descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 1, errors: 0,
        recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
      },
    },
  };
  const views: readonly DetailView[] = [{
    panel: '@detail/2/0', title: 'Issue detail', state: 'fetching', error: null,
    plugin: { reference: 'linear@1/issue-detail', kind: null, manifestHash: null, refresh: null, announcement: null },
  }];

  /** A records panel in `main`, with a row clicked and its popup not yet open. */
  async function clickRow() {
    vi.stubGlobal('ResizeObserver', FakeResizeObserver);
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(120);
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', ['a'])), layoutTab('lt-1', tile('r1'))], panels, summaries: [listPanel],
    });
    await waitFor(() => expect(panels.resultSends).toHaveLength(1));
    const result: PanelResultContent = {
      space: ALPHA, panel: 'a', resultId: '10' as DecimalU64, descriptorHash: 'descriptor', kindHash: HASH,
      descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
      result: parseResult({ records: [record] })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    };
    await act(async () => panels.resultSends[0]!.resolve(result));
    await waitFor(() => expect(panels.kindSends).toHaveLength(1));
    await act(async () => panels.kindSends[0]!.resolve(kind));
    const row = (await screen.findByText(record.title)).closest<HTMLElement>('[role="row"], [role="listitem"]')!;
    fireEvent.click(row);
    await act(async () => {});
    expect(owners).toHaveLength(1);
    return { app, owner: owners[0] as HeldDetail };
  }

  async function answer(app: Mounted, owner: HeldDetail) {
    owner.update(views);
    act(() => app.panels.emit({ ...owner.mutation!, kind: 'selection_reply', outcome: 'applied', valueJson: owner.mutation!.valueJson }));
    await act(async () => owner.adoption?.());
  }

  it('never opens', async () => {
    const { app, owner } = await clickRow();
    const pinned = within(document.querySelector('[data-tile-id="t1"]') as HTMLElement).getByRole('tab');
    vi.useFakeTimers();
    fireEvent.pointerDown(pinned, at([40, 120]));
    move(onLabel(1));
    wait(HOLD_SWITCH_MS);
    vi.useRealTimers();
    expect(drawnTiles()).toEqual(['r1']);
    await release(NOWHERE);
    await answer(app, owner);
    expect(screen.queryByTestId('detail-modal')).toBeNull();
  });
});
