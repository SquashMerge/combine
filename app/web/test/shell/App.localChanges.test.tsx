import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64 } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import type { PanelSummary, ResultAnnouncement, ScalarValue } from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { App } from '../../src/shell/App';
import {
  type Layout, file, files, foldButton, isOpen, layOut, lineAt, offsetOf, read, row, settle,
} from '../support/diffPanel';
import { fakeXtermFactory } from '../support/fakeXterm';
import { CHANGES_PANEL, DIFF_KIND, changesAnnouncement, changesPage, changesSummary } from '../support/localChanges';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const PATH = '/src/alpha';
const NATIVE = '7' as DecimalU64;

const layoutOf = (panels: string[], revision = '1'): LayoutSnapshot => ({
  space: PATH, layoutRevision: revision as DecimalU64, readOnly: false, error: null, dropped: null,
  tabs: oneTab({ type: 'tile', id: 'left', panels, active: panels[0] ?? null }),
});

const saved = (): ClientState => ({
  ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '1' as DecimalU64 },
  spaces: { [PATH]: emptySpaceState(PATH) },
});

let sized: Layout;
beforeEach(() => { sized = layOut(); });
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  forgetPanelView(HOST_A, PATH, CHANGES_PANEL);
});

async function mount(panels: string[]) {
  const port = new MemoryPanelPort();
  const layouts = new MemoryLayoutPort();
  let request = '0' as DecimalU64;
  layouts.onWatch = (_host, _space, id) => { request = id; };
  render(<App port={new MemoryHostsPort(snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH)])]))}
    clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, saved()]]))} layoutPort={layouts} panelPort={port}
    terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory} />);
  await waitFor(() => expect(layouts.calls.filter((call) => call.kind === 'watch')).toHaveLength(1));
  act(() => layouts.push(HOST_A, layoutOf(panels)));
  const list = (entries: PanelSummary[]) => act(() => port.emit({
    kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request,
    list: { space: PATH, panels: entries, closedPanels: [], skipped: [], error: null },
  }));
  const settings = (base?: ScalarValue) => act(() => port.emitSpacePlugins(HOST_A, {
    space: PATH, plugins: [], skipped: [],
    settings: { state: 'loaded', values: new Map(base === undefined ? [] : [['git.base', base]]), reason: null },
  }));
  /** The daemon read the folder again and announces the result. */
  const publish = async (announcement: ResultAnnouncement, records: JsonObject[]) => {
    list([changesSummary(announcement)]);
    const sent = () => port.resultSends.find((send) => send.resultId === announcement.resultId);
    await waitFor(() => expect(sent()).toBeDefined());
    await act(async () => sent()!.resolve(changesPage(PATH, announcement.resultId, records)));
    if (port.kindSends.length === 1) await act(async () => port.kindSends[0]!.resolve(DIFF_KIND));
    settle(sized);
  };
  return { port, layouts, list, settings, publish };
}

const viewedButton = (index: number) => within(row(index)).getByRole('button', { name: 'Viewed' });
const isViewed = (index: number) => viewedButton(index).getAttribute('aria-pressed') === 'true';
const base = () => screen.getByRole('button', { name: /^Compared with/ });

it('it opens from the picker', async () => {
  const app = await mount([]);
  app.list([]);
  app.settings();
  fireEvent.click(screen.getByRole('button', { name: 'Add panel' }));
  fireEvent.click(document.querySelector('[data-chooser-option="plugin"]')!, { detail: 1 });
  fireEvent.click(screen.getByRole('button', { name: /^Local changes/ }), { detail: 1 });
  expect(screen.queryByRole('textbox')).toBeNull();
  expect(app.port.creates).toMatchObject([
    { hostId: HOST_A, space: PATH, plugin: 'combine@1/changes', params: {}, title: 'Local changes', tile: 'left' },
  ]);
  await act(async () => app.port.creates[0]!.resolve(CHANGES_PANEL));
  act(() => app.layouts.push(HOST_A, layoutOf([CHANGES_PANEL], '2')));
  await app.publish(changesAnnouncement('10'), files(2, 5));
  expect(base().textContent).toBe('Compared with origin/main');
  expect(row(1)).not.toBeNull();
});

it('the base comes from the space\'s settings and is saved to them', async () => {
  const app = await mount([CHANGES_PANEL]);
  await app.publish(changesAnnouncement('10', { base: 'release/2' }), files(2, 5));
  expect(base().getAttribute('aria-disabled')).toBe('true');
  app.settings('release/2');
  expect(base().getAttribute('aria-disabled')).toBeNull();
  fireEvent.click(base());
  fireEvent.click(screen.getByRole('menuitemradio', { name: /Last commit/ }));
  expect(app.port.saves).toMatchObject([
    { hostId: HOST_A, space: PATH, key: 'git.base', value: 'HEAD', expected: 'release/2' },
  ]);
  await act(async () => app.port.saves[0]!.resolve({ approved: true }));
  app.settings('HEAD');
  expect(base().textContent).toBe('Compared with the last commit');
});

it('a save keeps my place', async () => {
  const app = await mount([CHANGES_PANEL]);
  app.settings();
  await app.publish(changesAnnouncement('10'), files(5));
  fireEvent.click(foldButton(0));
  settle(sized);
  for (const index of [1, 2]) {
    fireEvent.click(viewedButton(index));
    settle(sized);
  }
  expect([isViewed(1), isViewed(2)]).toEqual([true, true]);
  read(sized, 3, 42);
  base().focus();

  // The agent saves the second viewed file, and a merge starts.
  await app.publish(changesAnnouncement('20', { doing: 'merge', conflicts: 1 }), [
    file(0), file(1), file(2, 100, 'a1a1a1a..c2c2c2c'), file(3), file(4),
  ]);
  expect(screen.getByText(/Merge under way, 1 conflict/)).toBeTruthy();
  expect(offsetOf(lineAt(3, 42))).toBe(28);
  expect(document.activeElement).toBe(base());
  read(sized, 3, 1);
  expect([isOpen(0), isOpen(1), isOpen(3)]).toEqual([false, false, true]);
  expect([isViewed(1), isViewed(2)]).toEqual([true, false]);
});
