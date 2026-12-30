import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { listen, type Event } from '@tauri-apps/api/event';
import { createTauriPluginManagementPort } from '../../src/ipc/pluginManagement';
import { createTauriSpaceManagementPort } from '../../src/ipc/spaceManagement';
import { defaultClientState, type ClientState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import type { DetailView, PanelState, PanelSummary, SelectionMutation } from '../../src/model/panels';
import type { PluginOp } from '../../src/model/pluginManagement';
import { parseDescriptor, parseResult, type JsonObject } from '../../src/model/records';
import { App } from '../../src/shell/App';
import contract from '../fixtures/ipc-contract.json';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { holdDetailActivations, MemoryPanelPort, type HeldDetail } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

const PATH = '/src/alpha';
const NATIVE = '7' as DecimalU64;
const TARGET = { name: 'github', scope: { type: 'host' } } as const;
const mini = host('mini', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH)], { id: 'herdr-core', instance: 'core-a' });
const listed = { type: 'listed', installed: [], starters: [], starters_missing: false, settings_unusable: false };
const sources = {
  type: 'review', offer: null, updated_panels: null,
  review: { type: 'sources', target: TARGET, release: '2.2.1', sources: [] },
};

let receive: (event: Event<unknown>) => void;
const sent = () => vi.mocked(invoke).mock.calls
  .filter(([command]) => command === contract.commands.managePlugins)
  .map(([, args]) => (args as { op: PluginOp }).op);

beforeEach(() => {
  installTerminalDom();
  vi.resetAllMocks();
  vi.mocked(listen).mockImplementation(async (name, listener) => {
    if (name === contract.pluginManagementEvent) receive = listener as typeof receive;
    return () => undefined;
  });
  vi.mocked(invoke).mockImplementation(async () => String(vi.mocked(invoke).mock.calls.length));
});

/** Answers the newest plugin request. */
async function answer(result: object) {
  const request = String(vi.mocked(invoke).mock.calls.length);
  await act(async () => receive({
    event: contract.pluginManagementEvent, id: 1,
    payload: { hostId: HOST_A, connectionNumber: '1', request, result },
  }));
}

const tileLayout: LayoutSnapshot = {
  space: PATH, layoutRevision: '1' as DecimalU64, readOnly: false, error: null, dropped: null,
  tabs: oneTab({ type: 'split', dir: 'h', ratio: 0.5,
    a: { type: 'tile', id: 'left', panels: ['a'], active: 'a' },
    b: { type: 'tile', id: 'right', panels: [], active: null } }),
};

function summary(state: PanelState, unapproved: boolean): PanelSummary {
  return {
    id: 'a', title: 'a', renderer: 'records', revision: '1' as DecimalU64, state, lifetime: 'persistent',
    createdBy: null,
    error: state === 'failed' ? { code: 'not_approved', message: 'gh is not approved', line: null, column: null, snippet: null }
      : null,
    plugin: {
      reference: 'github@1/list', kind: { id: 'a/list', hash: 'ab'.repeat(32) }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null },
      announcement: state === 'failed' ? null : {
        resultId: '10' as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
        descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 1, errors: 0,
        recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
      },
      ...(unapproved ? { sourceApproval: TARGET } : {}),
    },
  };
}

async function mount() {
  const panels = new MemoryPanelPort();
  const activations = holdDetailActivations(panels);
  const layout = new MemoryLayoutPort();
  let request = '0' as DecimalU64;
  layout.onWatch = (_host, _space, id) => { request = id; };
  const state: ClientState = {
    ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '1' as DecimalU64 },
  };
  render(<App port={new MemoryHostsPort(snapshot([mini]))}
    clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
    layoutPort={layout} panelPort={panels} terminalPort={new MemoryTerminalPort()}
    createAdapter={fakeXtermFactory().factory} spaceManagementPort={createTauriSpaceManagementPort()}
    pluginManagementPort={createTauriPluginManagementPort()} />);
  await waitFor(() => expect(layout.calls.filter((call) => call.kind === 'watch')).toHaveLength(1));
  act(() => layout.push(HOST_A, tileLayout));
  const list = (entry: PanelSummary) => act(() => panels.emit({
    kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request,
    list: { space: PATH, panels: [entry], closedPanels: [], skipped: [], error: null },
  }));
  return { panels, layout, activations, list };
}

const shell = () => document.querySelector('.shell')!;
const screenDialog = () => screen.queryByRole('dialog', { name: 'Plugins' });
const click = (element: HTMLElement) => {
  element.focus();
  fireEvent.click(element, { detail: 1 });
};
const escape = () => fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' });
const button = (name: string) => screen.getByRole('button', { name });
const linkIn = () => within(document.querySelector<HTMLElement>('.data-panel')!)
  .queryByRole('button', { name: 'Review sources' });

it('opens from the rail for the selected host and gives the focus back', async () => {
  await mount();
  const opener = screen.getByTestId('plugins-open');
  expect(opener.textContent).toBe('Plugins…');
  click(opener);
  expect(screenDialog()).not.toBeNull();
  expect(shell().hasAttribute('inert')).toBe(true);
  expect((screen.getByTestId('plugins-host') as HTMLButtonElement).value).toBe(HOST_A);
  await waitFor(() => expect(sent()).toEqual([{ type: 'list' }]));
  await answer(listed);
  expect(screen.getByText('No plugins installed.')).toBeTruthy();

  // Only one of the two screens at a time.
  fireEvent.click(screen.getByTestId('space-manage'));
  expect(screen.queryByRole('dialog', { name: 'Manage spaces' })).toBeNull();

  escape();
  expect(screenDialog()).toBeNull();
  expect(shell().hasAttribute('inert')).toBe(false);
  expect(document.activeElement).toBe(opener);
});

it('does not open over the move picker', async () => {
  const app = await mount();
  app.list(summary('validated', false));
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const entry = within(screen.getByRole('listbox')).getAllByRole('option')
    .find((option) => option.querySelector('.label')?.textContent === 'Move tile to…')!;
  fireEvent.click(entry, { detail: 1 });
  const picker = screen.getByRole('dialog', { name: 'Move this tile to' });
  fireEvent.click(screen.getByTestId('plugins-open'));
  expect(screenDialog()).toBeNull();
  expect(picker.isConnected).toBe(true);
});

it('opens a failed panel\'s source review from its tile and returns to the link', async () => {
  const app = await mount();
  app.list(summary('failed', true));
  expect(screen.getByText("This plugin has a source you haven't approved on this host.")).toBeTruthy();
  const link = linkIn()!;
  click(link);
  expect(screen.getByRole('alertdialog', { name: 'Review github' })).toBeTruthy();
  expect(document.activeElement).toBe(button('Cancel'));
  await waitFor(() => expect(sent()).toEqual([{ type: 'preview', of: { type: 'sources', target: TARGET } }]));
  await answer(sources);
  expect(screen.getByRole('alertdialog', { name: 'Approve sources for github?' })).toBeTruthy();
  escape();
  await waitFor(() => expect(sent().at(-1)).toEqual({ type: 'list' }));
  await answer(listed);
  click(button('Close'));
  expect(screenDialog()).toBeNull();
  expect(document.activeElement).toBe(link);
});

it('returns to the panel once its link is gone', async () => {
  const app = await mount();
  app.list(summary('failed', true));
  click(linkIn()!);
  app.list(summary('failed', false));
  escape();
  escape();
  expect(screenDialog()).toBeNull();
  expect(document.activeElement).toBe(document.querySelector('.data-panel[data-panel-id="a"]'));
});

it('opens from the detail modal, closing it first, and returns to the row', async () => {
  const app = await mount();
  app.list(summary('validated', false));
  await waitFor(() => expect(app.panels.resultSends).toHaveLength(1));
  await act(async () => app.panels.resultSends[0]!.resolve({
    space: PATH, panel: 'a', resultId: '10' as DecimalU64, descriptorHash: 'descriptor', kindHash: 'ab'.repeat(32),
    descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
    result: parseResult({ records: [{ title: 'Selected issue', ref: { id: '7' } }] })!,
    appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  }));
  const definition: JsonObject = {
    record: { type: 'object', properties: { title: { type: 'string' }, ref: { type: 'object' } } },
    selection: { sets: 'selected_issue', value: '/ref', schema: { type: 'object' } },
    view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [{ type: 'select', value: '/ref' }] } },
  };
  await act(async () => app.panels.kindSends[0]!.resolve(definition));
  const row = (await screen.findByText('Selected issue')).closest<HTMLElement>('[role="listitem"]')!;
  fireEvent.click(row);
  const [owner] = app.activations as HeldDetail[];
  const failed: DetailView = {
    panel: '@detail/2/0', title: 'Issue detail', state: 'failed',
    error: { code: 'not_approved', message: 'gh is not approved', line: null, column: null, snippet: null },
    plugin: {
      reference: 'github@1/detail', kind: null, manifestHash: null, refresh: null, announcement: null,
      sourceApproval: TARGET,
    },
  };
  owner!.update([failed]);
  const mutation = owner!.mutation as SelectionMutation;
  act(() => app.panels.emit({ ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson: mutation.valueJson }));
  await act(async () => owner!.adoption?.());
  click(within(screen.getByTestId('detail-modal')).getByRole('button', { name: 'Review sources' }));
  expect(screen.queryByTestId('detail-modal')).toBeNull();
  expect(owner!.retired).toBe(true);
  expect(screen.getByRole('alertdialog', { name: 'Review github' })).toBeTruthy();
  expect(document.activeElement).toBe(button('Cancel'));
  await waitFor(() => expect(sent()).toHaveLength(1));
  await answer(sources);
  escape();
  escape();
  expect(screenDialog()).toBeNull();
  expect(document.activeElement).toBe(row);
});

it('opens from the picker with no plugins and returns to the tile\'s add button', async () => {
  const app = await mount();
  act(() => app.panels.emitSpacePlugins(HOST_A, {
    space: PATH, plugins: [], skipped: [], settings: { state: 'loaded', values: new Map(), reason: null },
  }));
  const add = () => within(document.querySelector<HTMLElement>('[data-tile-id="right"]')!)
    .getByRole('button', { name: 'Add panel' });
  click(add());
  fireEvent.click(document.querySelector('[data-chooser-option="plugin"]')!, { detail: 1 });
  click(within(screen.getByRole('dialog', { name: 'Add a panel' })).getByRole('button', { name: 'Open Plugins' }));
  expect(screen.queryByRole('dialog', { name: 'Add a panel' })).toBeNull();
  expect(screenDialog()).not.toBeNull();
  expect(document.activeElement).toBe(screen.getByTestId('plugins-host'));
  escape();
  expect(document.activeElement).toBe(add());
});
