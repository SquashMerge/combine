/** The app on two spaces of one host, with layout, panels and Tracker items as a test gives them (#503). */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { HostView, ItemLink, TrackerItem } from '../../src/model/hosts';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode, LayoutTab } from '../../src/model/layout';
import { PanelRequestError, type PanelList, type PanelSummary } from '../../src/model/panels';
import { TRACKER_TAB } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from './fakeXterm';
import { MemoryClientStatePort } from './memoryClientStatePort';
import { MemoryHostsPort } from './memoryHostsPort';
import { MemoryLayoutPort } from './memoryLayoutPort';
import { MemoryOpenUrlPort } from './memoryOpenUrlPort';
import { MemoryPanelPort } from './memoryPanelPort';
import { MemoryTerminalActionPort } from './memoryTerminalActionPort';
import { MemoryTerminalPort } from './memoryTerminalPort';
import { HOST_A, agent, host, snapshot, space, terminal } from './snapshots';
import { installTerminalDom } from './terminalDom';
import { NOW, item } from './trackerItems';

export const ALPHA = '/src/alpha';
export const BETA = '/src/beta';
export const AGENTS = [terminal('term-1', 'codex', 'codex', 'running', agent('working'))];

export const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
export const layoutTab = (id: string, root: LayoutNode, name: string | null = null): LayoutTab => ({ id, name, root });
export const ALPHA_TABS = [layoutTab('main', tile('t1', ['p1', 'p2'])), layoutTab('lt-1', tile('r1', ['p3']), 'Review')];
export const BETA_TABS = [layoutTab('main', tile('b1', ['q1']))];

export const summary = (id: string, renderer: PanelSummary['renderer'] = 'markdown', lifetime: PanelSummary['lifetime'] = 'persistent'): PanelSummary => ({
  id, title: id, renderer, revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime,
});

export const linking = (number: number, link: ItemLink, path = ALPHA): TrackerItem => item(number, { space: path, links: [link] });
export const toPanel = (id: string, title: string | null = null): ItemLink => ({ panel: { id, title } });

export function hostOf(items: TrackerItem[], connected = true): HostView {
  const spaces = [space(HOST_A, ALPHA, AGENTS), space(HOST_A, BETA, [])];
  return {
    ...host('mac', HOST_A, connected ? { kind: 'connected' } : { kind: 'dropped', reason: 'closed', detail: null, retryInMs: 4000 }, spaces, { id: 'herdr-core', instance: 'core-a' }),
    tracker: items,
  };
}

export async function mountApp(items: TrackerItem[], tabs = ALPHA_TABS) {
  const panels = new MemoryPanelPort();
  panels.autoAnswer((panel) => ({
    space: ALPHA, id: panel, revision: '1' as DecimalU64, renderer: 'markdown', source: `# ${panel}`, state: 'validated', error: null,
  }));
  const hostsPort = new MemoryHostsPort(snapshot([hostOf(items)]));
  const layoutPort = new MemoryLayoutPort();
  const state: ClientState = {
    ...defaultClientState(),
    lastSpace: { spaceId: ALPHA, selectedAtMs: '5' as DecimalU64 },
    spaces: { [ALPHA]: emptySpaceState(ALPHA), [BETA]: emptySpaceState(BETA) },
  };
  let watched = { space: ALPHA, request: null as DecimalU64 | null };
  layoutPort.onWatch = (_host, path, request) => {
    watched = { space: path, request };
  };
  render(
    <App
      port={hostsPort}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
      terminalActionPort={new MemoryTerminalActionPort()}
      openUrlPort={new MemoryOpenUrlPort()}
      panelPort={panels}
      now={() => NOW}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panels.listenerCount()).toBe(2));
  let revision = 1;
  const layout = async (tabs: LayoutTab[], readOnly = false) => {
    revision += 1;
    act(() => layoutPort.push(HOST_A, {
      space: watched.space, layoutRevision: String(revision) as DecimalU64, tabs, readOnly, error: null, dropped: null,
    }));
    await act(async () => {});
  };
  const list = async (ids: (string | PanelSummary)[], closed: string[] = [], request = watched.request) => {
    const value: PanelList = {
      space: watched.space, skipped: [], error: null,
      panels: ids.map((id) => (typeof id === 'string' ? summary(id) : id)),
      closedPanels: closed.map((id) => ({ id, title: id, renderer: 'markdown' as const })),
    };
    act(() => panels.emit({ kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request, list: value }));
    await act(async () => {});
  };
  await layout(tabs);
  await list(['p1', 'p2', 'p3']);
  /** The daemon answers the watch of the space just selected. */
  const answer = async () => {
    await layout(BETA_TABS);
    await list(['q1']);
  };
  let sent = 1;
  const hosts = async (connected: boolean) => {
    sent += 1;
    act(() => hostsPort.push(snapshot([hostOf(items, connected)], String(sent))));
    await act(async () => {});
  };
  return { panels, layoutPort, layout, list, answer, hosts };
}

export const button = (name: string | RegExp) => screen.getAllByRole('button', { name })[0]!;
const click = async (element: Element) => {
  fireEvent.mouseDown(element, { detail: 1 });
  fireEvent.click(element, { detail: 1 });
  await act(async () => {});
};
/** Opens the popup of the rail's row, of any space, whose links have `name`, and gives that link. */
export const linkInPopup = async (name: string) => {
  await click(screen.getByRole('button', { name: 'All' }));
  for (const row of document.querySelectorAll('.tracker .tracker-open')) {
    await click(row);
    const popup = within(screen.getByRole('dialog'));
    const link = popup.queryByRole('button', { name });
    if (link !== null) return link;
    await click(popup.getByRole('button', { name: 'Close' }));
  }
  throw new Error(`no row of the rail links to ${name}`);
};
/** A press on a link in the popup of its row. */
export const pressLink = async (name: string) => click(await linkInPopup(name));
export const press = async (name: string | RegExp) => click(button(name));
export const alert = () => document.querySelector('.tracker-error')?.textContent;
export const shownSpace = () => document.querySelector('.space-button[aria-current="true"] .space-name')?.textContent;
export const shownPanelTab = () => [...document.querySelectorAll('.tile [role="tab"][aria-selected="true"]')].map((tab) => tab.textContent);
export const focusedTile = () => document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
export const settle = async (run: () => void) => {
  await act(async () => run());
};
export const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });
