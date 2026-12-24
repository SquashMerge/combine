import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { type ClientSpaceState, type ClientState, defaultClientState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import { PANELS_LOADING, type PanelContent, type PanelList, type PanelSummary } from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { App } from '../../src/shell/App';
import { DeferredClientStatePort } from '../support/deferredClientStatePort';
import { type ClientStateWrite, MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const PATH = '/src/alpha';
const connected = { kind: 'connected' } as const;

const layout: LayoutSnapshot = {
  space: PATH,
  layoutRevision: '1' as DecimalU64,
  tabs: oneTab({ type: 'tile', id: 't1', panels: ['rec'], active: 'rec' }),
  readOnly: false,
  error: null,
  dropped: null,
};

function summary(id: string): PanelSummary {
  return {
    id,
    title: id,
    renderer: 'records',
    revision: '1' as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: null,
    lifetime: 'persistent',
    plugin: null,
  };
}

function content(id: string): PanelContent {
  const descriptor = parseDescriptor({
    record_type: 'combine/row@1',
    columns: [
      { id: 'name', label: 'Name', type: 'text' },
      { id: 'status', label: 'Status', type: 'text' },
    ],
  });
  const records = [
    { key: 'a', cells: { name: 'alpha', status: 'Open' } },
    { key: 'b', cells: { name: 'beta', status: 'Done' } },
    { key: 'c', cells: { name: 'gamma', status: 'Open' } },
  ];
  return {
    space: PATH,
    id,
    revision: '1' as DecimalU64,
    renderer: 'records',
    source: '',
    state: 'validated',
    error: null,
    descriptor,
    result: parseResult({ type: 'combine/row@1', records }),
  };
}

const SELECTION_STATE = { selected_issue: '{"id":18446744073709551615,"nested":{"a":[1.0]}}' };

function stored(viewState?: ClientSpaceState['viewState']): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: {
      [PATH]: {
        spaceId: PATH,
        focusedTile: null,
        activeTerminal: null,
        activeTabs: {},
        selectionState: SELECTION_STATE,
        ...(viewState === undefined ? {} : { viewState }),
      },
    },
  };
}

const view = (value: unknown) => ({ rec: { table: value } }) as NonNullable<ClientSpaceState['viewState']>;

function list(ids: string[], extra: Partial<PanelList> = {}): PanelList {
  return { space: PATH, panels: ids.map(summary), closedPanels: [], skipped: [], error: null, ...extra };
}

async function mount(state: ClientState, panels: PanelList | null = list(['rec'])) {
  const panelPort = new MemoryPanelPort();
  panelPort.autoAnswer((panel) => content(panel));
  const layoutPort = new MemoryLayoutPort();
  layoutPort.onWatch = (_host, _space, request) => { panelPort.watchRequest = request; };
  const clientStatePort = new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]));
  render(
    <App
      terminalPort={new MemoryTerminalPort()}
      port={new MemoryHostsPort(snapshot([host('mac', HOST_A, connected, [space(HOST_A, PATH)])]))}
      clientStatePort={clientStatePort}
      layoutPort={layoutPort}
      panelPort={panelPort}
      newTileId={() => 't-new'}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panelPort.listenerCount()).toBe(2));
  act(() => layoutPort.push(HOST_A, layout));
  if (panels !== null) emitList(panelPort, panels);
  return { panelPort, clientStatePort, layoutPort };
}

const emitList = (panelPort: MemoryPanelPort, panels: PanelList) =>
  act(() => panelPort.emit({
    kind: 'list', nativeSession: panelPort.nativeSession, hostId: HOST_A,
    request: panelPort.watchRequest, list: panels,
  }));

const table = () => document.querySelector('[data-tile-id="t1"] .records-table') as HTMLElement;
const names = () =>
  [...(table()?.querySelectorAll('[role="row"][data-position]') ?? [])].map(
    (row) => row.querySelector('[role="gridcell"]')?.textContent,
  );
const headers = () =>
  [...(table()?.querySelectorAll('.records-header') ?? [])].map((header) => header.firstElementChild?.textContent);
const writes = (clientStatePort: { writes: ClientStateWrite[] }) =>
  clientStatePort.writes.filter((write) => write.kind === 'space');
const lastWrite = (clientStatePort: { writes: ClientStateWrite[] }) => {
  const write = writes(clientStatePort).at(-1);
  if (write === undefined || write.kind !== 'space') throw new Error('no space write');
  return write.state;
};
const widen = () =>
  fireEvent.keyDown(table().querySelector('.records-resize') as HTMLElement, { key: 'ArrowRight' });

const SAVED = { timeout: 3000 };

describe('App table view state', () => {
  it('a_stored_table_view_state_is_applied_after_a_restart', async () => {
    await mount(stored(view({ version: 1, filters: { status: { values: ['Done'] } } })));
    await waitFor(() => expect(names()).toEqual(['beta']));
    expect(within(table()).getByRole('button', { name: 'Filter Status (filtered)' })).toBeTruthy();
  });

  it('a_filter_change_is_written_to_the_space_view_state', async () => {
    const { clientStatePort } = await mount(stored());
    await waitFor(() => expect(names()).toHaveLength(3));
    fireEvent.click(within(table()).getByRole('button', { name: 'Filter Status' }));
    const popover = within(document.body).getByRole('dialog');
    fireEvent.click(within(popover).getAllByRole('option').find((o) => o.textContent?.startsWith('Done')) as HTMLElement);
    expect(writes(clientStatePort)).toHaveLength(0);
    await waitFor(() => expect(writes(clientStatePort)).toHaveLength(1), SAVED);
    expect(lastWrite(clientStatePort).viewState).toEqual(view({ version: 1, filters: { status: { values: ['Done'] } } }));
    expect(lastWrite(clientStatePort).selectionState).toEqual(SELECTION_STATE);
    await waitFor(() => expect(names()).toEqual(['beta']));
  });

  it('a_stored_column_name_is_applied_after_a_restart', async () => {
    await mount(stored(view({ version: 1, names: { status: 'Stage' } })));
    await waitFor(() => expect(headers()).toEqual(['Name', 'Stage']));
    expect(within(table()).getByRole('button', { name: 'Filter Stage' })).toBeTruthy();
  });

  it('a_rename_is_written_to_the_space_view_state_and_a_reconnect_keeps_it', async () => {
    const { clientStatePort, panelPort } = await mount(stored(view({ version: 1, widths: { name: 200 } })));
    await waitFor(() => expect(names()).toHaveLength(3));
    const columns = within(table()).getByRole('button', { name: 'Columns' });
    columns.focus();
    fireEvent.click(columns);
    const chooser = within(document.body).getByRole('dialog', { name: 'Columns' });
    const rename = within(chooser).getByRole('button', { name: 'Rename Status' });
    rename.focus();
    fireEvent.click(rename);
    const field = within(chooser).getByRole('textbox', { name: 'Rename Status' }) as HTMLInputElement;
    fireEvent.input(Object.assign(field, { value: 'Stage' }));
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(headers()).toEqual(['Name', 'Stage']);
    // Focusing the tile writes the space state too, so wait for the write that carries the name.
    await waitFor(
      () =>
        expect(lastWrite(clientStatePort).viewState).toEqual(
          view({ version: 1, widths: { name: 200 }, names: { status: 'Stage' } }),
        ),
      SAVED,
    );
    const before = table();
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    emitList(panelPort, list([], { error: PANELS_LOADING }));
    emitList(panelPort, list(['rec']));
    await waitFor(() => expect(names()).toHaveLength(3));
    expect(table()).toBe(before);
    expect(headers()).toEqual(['Name', 'Stage']);
  });

  it('the_next_write_prunes_view_state_of_gone_panels_and_keeps_layout_listed_skipped_and_closed_ones', async () => {
    const entry = { table: { version: 1, widths: { name: 200 } } };
    const { panelPort, clientStatePort } = await mount(
      stored({ gone: entry, listed: entry, skipped: entry, closed: entry, removed: entry }),
      null,
    );
    expect(names()).toEqual([]);
    emitList(
      panelPort,
      list(['rec', 'listed'], {
        panels: [summary('rec'), summary('listed'), { ...summary('removed'), state: 'removed' }],
        skipped: [{ panel: 'skipped', reason: 'no plugin' }],
        closedPanels: [{ id: 'closed', title: null, renderer: 'records' }],
      }),
    );
    await waitFor(() => expect(names()).toHaveLength(3));
    widen();
    await waitFor(() => expect(writes(clientStatePort)).toHaveLength(1), SAVED);
    expect(Object.keys(lastWrite(clientStatePort).viewState ?? {}).sort()).toEqual(['closed', 'listed', 'rec', 'skipped']);
  });

  it('a_reconnect_keeps_the_table_and_its_filters', async () => {
    const { panelPort } = await mount(stored(view({ version: 1, filters: { status: { values: ['Done'] } } })));
    await waitFor(() => expect(names()).toEqual(['beta']));
    const before = table();
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    emitList(panelPort, list([], { error: PANELS_LOADING }));
    expect(table()).toBe(before);
    expect(names()).toEqual(['beta']);
    emitList(panelPort, list(['rec']));
    await waitFor(() => expect(names()).toEqual(['beta']));
    expect(table()).toBe(before);
  });

  // A scratch-list failure and a frame-trimmed list both carry an error, and a list may be partial.
  it.each([
    ['a scratch-list error', { error: 'cannot list the scratch panels: denied' }],
    ['closed panels trimmed to fit a frame', { error: 'closed panels trimmed to fit one frame' }],
  ] as const)(
    'a_list_with_%s_after_a_reconnect_never_prunes_view_state',
    async (_name, extra) => {
      const entry = { table: { version: 1, widths: { name: 200 } } };
      const { panelPort, clientStatePort } = await mount(stored({ rec: entry, other: entry }), list(['rec', 'other']));
      await waitFor(() => expect(names()).toHaveLength(3));
      act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
      emitList(panelPort, list([], { error: PANELS_LOADING }));
      emitList(panelPort, list(['rec'], extra));
      widen();
      await waitFor(() => expect(writes(clientStatePort)).toHaveLength(1), SAVED);
      expect(Object.keys(lastWrite(clientStatePort).viewState ?? {}).sort()).toEqual(['other', 'rec']);
    },
  );

  it('a_loading_list_after_a_reconnect_never_prunes_view_state', async () => {
    const entry = { table: { version: 1, widths: { name: 200 } } };
    const { panelPort, clientStatePort, layoutPort } = await mount(stored({ rec: entry, gone: entry }), list(['rec']));
    await waitFor(() => expect(names()).toHaveLength(3));
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    emitList(panelPort, list([], { error: PANELS_LOADING }));
    widen();
    await waitFor(() => expect(writes(clientStatePort)).toHaveLength(1), SAVED);
    expect(Object.keys(lastWrite(clientStatePort).viewState ?? {}).sort()).toEqual(['gone', 'rec']);
    // A fresh, complete, error-free list is authoritative again.
    act(() => layoutPort.push(HOST_A, layout));
    emitList(panelPort, list(['rec']));
    widen();
    await waitFor(() => expect(writes(clientStatePort)).toHaveLength(2), SAVED);
    expect(Object.keys(lastWrite(clientStatePort).viewState ?? {})).toEqual(['rec']);
  });

  describe('before the host client state loads', () => {
    async function mountDeferred(paths: string[] = [PATH]) {
      const panelPort = new MemoryPanelPort();
      panelPort.autoAnswer((panel) => content(panel));
      const layoutPort = new MemoryLayoutPort();
      layoutPort.onWatch = (_host, _space, request) => { panelPort.watchRequest = request; };
      const clientStatePort = new DeferredClientStatePort();
      render(
        <App
          terminalPort={new MemoryTerminalPort()}
          port={new MemoryHostsPort(snapshot([host('mac', HOST_A, connected, paths.map((path) => space(HOST_A, path)))]))}
          clientStatePort={clientStatePort}
          layoutPort={layoutPort}
          panelPort={panelPort}
          newTileId={() => 't-new'}
        />,
      );
      await waitFor(() => expect(clientStatePort.loads).toHaveLength(1));
      await waitFor(() => expect(panelPort.listenerCount()).toBe(2));
      fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
      await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
      act(() => layoutPort.push(HOST_A, layout));
      emitList(panelPort, list(['rec', 'other']));
      await waitFor(() => expect(names()).toHaveLength(3));
      return { panelPort, clientStatePort, layoutPort };
    }

    const debounce = () => act(() => new Promise((resolve) => setTimeout(resolve, 700)));

    it('a_table_edit_saved_before_the_load_is_merged_into_the_loaded_state', async () => {
      const { clientStatePort } = await mountDeferred();
      widen();
      await debounce();
      expect(writes(clientStatePort)).toHaveLength(0);
      const loaded = stored({ other: { table: { version: 1, widths: { status: 90 } }, keep: 1 } });
      await act(async () => clientStatePort.resolve(HOST_A, { ...loaded, lastSpace: null }));
      await waitFor(() => expect(writes(clientStatePort)).toHaveLength(1));
      const write = writes(clientStatePort)[0];
      if (write?.kind !== 'space') throw new Error('no space write');
      expect(write.path).toBe(PATH);
      expect(write.state.selectionState).toEqual(SELECTION_STATE);
      expect(write.state.viewState).toEqual({
        other: { table: { version: 1, widths: { status: 90 } }, keep: 1 },
        rec: { table: { version: 1, widths: { name: expect.any(Number) } } },
      });
      // The table keeps the width the user chose; the loaded state does not reset it.
      await debounce();
      expect(writes(clientStatePort)).toHaveLength(1);
    });

    it('a_table_shown_again_before_the_load_starts_from_its_queued_state', async () => {
      const { clientStatePort, layoutPort, panelPort } = await mountDeferred([PATH, '/src/beta']);
      widen();
      fireEvent.click(screen.getByRole('button', { name: 'beta' }));
      await waitFor(() => expect(table()).toBeNull());
      fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
      await waitFor(() => expect(layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(3));
      act(() => layoutPort.push(HOST_A, layout));
      emitList(panelPort, list(['rec', 'other']));
      await waitFor(() => expect(names()).toHaveLength(3));
      fireEvent.keyDown(table().querySelectorAll('.records-resize')[1] as HTMLElement, { key: 'ArrowRight' });
      await debounce();
      expect(writes(clientStatePort)).toHaveLength(0);
      await act(async () => clientStatePort.resolve(HOST_A, { ...stored(), lastSpace: null }));
      await waitFor(() => expect(writes(clientStatePort)).toHaveLength(1));
      expect(lastWrite(clientStatePort).viewState).toEqual({ rec: { table: { version: 1, widths: { name: 136, status: 136 } } } });
      expect(lastWrite(clientStatePort).selectionState).toEqual(SELECTION_STATE);
    });

    it('a_queued_removal_wins_over_the_loaded_state_and_seeds_the_default_view', async () => {
      const { clientStatePort, layoutPort, panelPort } = await mountDeferred([PATH, '/src/beta']);
      // Filter, then clear: the table's queued entry is null (nothing to store).
      fireEvent.click(within(table()).getByRole('button', { name: 'Filter Status' }));
      const popover = within(document.body).getByRole('dialog');
      fireEvent.click(within(popover).getAllByRole('option').find((o) => o.textContent?.startsWith('Done')) as HTMLElement);
      await waitFor(() => expect(names()).toEqual(['beta']));
      fireEvent.click(within(table()).getByRole('button', { name: 'Clear filters' }));
      fireEvent.click(screen.getByRole('button', { name: 'beta' }));
      await waitFor(() => expect(table()).toBeNull());
      fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
      await waitFor(() => expect(layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(3));
      act(() => layoutPort.push(HOST_A, layout));
      emitList(panelPort, list(['rec', 'other']));
      await waitFor(() => expect(names()).toHaveLength(3));
      await act(async () =>
        clientStatePort.resolve(HOST_A, { ...stored(view({ version: 1, filters: { status: { values: ['Open'] } } })), lastSpace: null }),
      );
      await waitFor(() => expect(writes(clientStatePort)).toHaveLength(1));
      expect(lastWrite(clientStatePort).viewState).toBeUndefined();
      await debounce();
      expect(names()).toHaveLength(3);
    });

    it('an_unmount_flush_before_the_load_is_merged_into_its_space', async () => {
      const { clientStatePort } = await mountDeferred([PATH, '/src/beta']);
      widen();
      fireEvent.click(screen.getByRole('button', { name: 'beta' }));
      await waitFor(() => expect(table()).toBeNull());
      expect(writes(clientStatePort)).toHaveLength(0);
      await act(async () => clientStatePort.resolve(HOST_A, { ...stored(), lastSpace: null }));
      await waitFor(() => expect(writes(clientStatePort)).toHaveLength(1));
      const write = writes(clientStatePort)[0];
      if (write?.kind !== 'space') throw new Error('no space write');
      expect(write.path).toBe(PATH);
      expect(write.state.viewState).toEqual({ rec: { table: { version: 1, widths: { name: expect.any(Number) } } } });
    });
  });
});
