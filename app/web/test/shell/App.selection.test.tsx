import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { defaultClientState, emptySpaceState, type ClientState } from '../../src/model/clientState';
import type { DecimalU64, TermId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import { PANELS_LOADING, PanelRequestError, type PanelList, type PanelResultContent, type PanelSummary, type ResultAnnouncement, type SelectionMutation } from '../../src/model/panels';
import { parseDescriptor, parseResult, type JsonObject } from '../../src/model/records';
import { App } from '../../src/shell/App';
import { DeferredClientStatePort } from '../support/deferredClientStatePort';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot, space, terminal } from '../support/snapshots';

const PATH = '/src/alpha';
const NATIVE = '7' as DecimalU64;
const VALUE = '{"backend":"linear","id":"7"}';
const list = (error: string | null = null): PanelList => ({
  space: PATH, panels: [], closedPanels: [], skipped: [], error,
});

const saved = (selectionState: Record<string, string> = { selected_issue: VALUE }): ClientState => ({
    ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '1' as DecimalU64 },
    spaces: { [PATH]: { ...emptySpaceState(PATH), selectionState } },
});

async function mount(options: {
  panels?: MemoryPanelPort; layout?: MemoryLayoutPort; state?: MemoryClientStatePort | DeferredClientStatePort; initial?: ClientState;
  terminals?: boolean;
} = {}) {
  const panels = options.panels ?? new MemoryPanelPort();
  const layout = options.layout ?? new MemoryLayoutPort();
  const state = options.state ?? new MemoryClientStatePort(new Map([[HOST_A, options.initial ?? saved()]]));
  let request = '0' as DecimalU64;
  const onWatch = layout.onWatch;
  layout.onWatch = (host, space, id) => { request = id; onWatch?.(host, space, id); };
  const rendered = render(<App port={new MemoryHostsPort(snapshot([
    host('mac', HOST_A, { kind: 'connected' }, [
      space(HOST_A, PATH, options.terminals ? [terminal('term-1', 'build'), terminal('term-2', 'deploy')] : []),
      space(HOST_A, '/src/beta'),
    ]),
    host('remote', HOST_B, { kind: 'connected' }, [space(HOST_B, '/remote')]),
  ]))} clientStatePort={state} layoutPort={layout} panelPort={panels} terminalPort={new MemoryTerminalPort()}
    createAdapter={fakeXtermFactory().factory} />);
  await waitFor(() => expect(layout.calls.filter((call) => call.kind === 'watch')).toHaveLength(1));
  const authority = (error: string | null = null, correlated = true, entries: PanelSummary[] = [], nativeSession = NATIVE) => act(() => panels.emit({
    kind: 'list', hostId: HOST_A, nativeSession,
    request: correlated ? request : null, list: { ...list(error), panels: entries },
  }));
  return { panels, layout, state, authority, ...rendered };
}

function unavailable(panels: MemoryPanelPort, mutation: SelectionMutation) {
  act(() => panels.emit({
    ...mutation, kind: 'selection_reply', outcome: 'unavailable',
    code: 'invalid_request', message: "the space's selection bindings are still loading; try again",
  }));
}

describe('App selection authority', () => {
  it('known_non_application_waits_for_newer_same_space_authority', async () => {
    const { panels, state, authority, unmount } = await mount();
    authority(null, false); // An uncorrelated cache/push cannot authorize the first restore.
    expect(panels.selections).toHaveLength(0);
    authority();
    expect(panels.selections).toHaveLength(1);
    const first = panels.selections[0]!;
    expect(first).toMatchObject({ reason: 'restore', valueJson: VALUE, nativeSession: NATIVE });
    unavailable(panels, first);
    expect(panels.selections).toHaveLength(1);
    expect(state.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
    authority('cannot list');
    expect(panels.selections).toHaveLength(1);
    authority();
    expect(panels.selections).toHaveLength(2);
    expect(panels.selections[1]).toMatchObject({ ...first, mutation: expect.any(String) });
    expect(panels.selections[1]!.mutation).not.toBe(first.mutation);
    unmount();
  });

  it('installs_the_async_listener_before_watch_and_holds_early_lists_and_pushes', async () => {
    let listen = (): void => {};
    let watched = (): void => {};
    const panels = new MemoryPanelPort();
    panels.listenGate = new Promise<void>((resolve) => { listen = resolve; });
    const layout = new MemoryLayoutPort();
    layout.watchGate = new Promise<void>((resolve) => { watched = resolve; });
    layout.onWatch = (_host, _space, request) => {
      panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request, list: list() });
      panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: null, list: list() });
    };
    const mounting = mount({ panels, layout });
    await act(async () => {});
    expect(layout.calls).toHaveLength(0);
    await act(async () => listen());
    const app = await mounting;
    expect(panels.selections).toHaveLength(0);
    await act(async () => watched());
    expect(panels.selections).toHaveLength(1);
    expect(panels.selections[0]!.reason).toBe('restore');
    app.unmount();
  });

  it.each([
    ['loading', PANELS_LOADING],
    ['list_error', 'cannot list panels'],
  ] as const)('buffered_valid_then_%s_waits_for_new_authority', async (_name, error) => {
    const panels = new MemoryPanelPort();
    const layout = new MemoryLayoutPort();
    let watched = (): void => {};
    layout.watchGate = new Promise<void>((resolve) => { watched = resolve; });
    layout.onWatch = (_host, _space, request) => {
      panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request, list: list() });
      panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: null, list: list(error) });
    };
    const app = await mount({ panels, layout });
    expect(panels.selections).toHaveLength(0);
    await act(async () => watched());
    expect(panels.selections).toHaveLength(0);
    expect(app.state.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
    app.authority(null, false);
    expect(panels.selections).toHaveLength(1);
    expect(panels.selections[0]).toMatchObject({ reason: 'restore', nativeSession: NATIVE, valueJson: VALUE });
  });

  it.each(['after_return', 'synchronous'] as const)(
    'buffered_valid_lists_do_not_release_known_rejection_%s', async (replyTiming) => {
      const panels = new MemoryPanelPort();
      const layout = new MemoryLayoutPort();
      let watched = (): void => {};
      layout.watchGate = new Promise<void>((resolve) => { watched = resolve; });
      layout.onWatch = (_host, _space, request) => {
        panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request, list: list() });
        panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: null, list: list() });
      };
      if (replyTiming === 'synchronous') panels.onSelection = (mutation) => {
        if (panels.selections.length === 1) panels.emit({
          ...mutation, kind: 'selection_reply', outcome: 'unavailable',
          code: 'invalid_request', message: "the space's selection bindings are still loading; try again",
        });
      };
      const app = await mount({ panels, layout });
      expect(panels.selections).toHaveLength(0);
      await act(async () => watched());
      expect(panels.selections).toHaveLength(1);
      const first = panels.selections[0]!;
      if (replyTiming === 'after_return') unavailable(panels, first);
      expect(panels.selections).toHaveLength(1);
      expect(app.state.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
      expect(screen.queryByText('selection dropped')).toBeNull();
      app.authority(null, false);
      expect(panels.selections).toHaveLength(2);
      expect(panels.selections[1]).toMatchObject({ ...first, mutation: expect.any(String) });
      expect(panels.selections[1]!.mutation).not.toBe(first.mutation);
    },
  );

  it('a_newer_valid_list_since_send_can_release_a_known_rejection_immediately', async () => {
    const { panels, authority } = await mount();
    authority();
    const first = panels.selections[0]!;
    authority();
    unavailable(panels, first);
    expect(panels.selections).toHaveLength(2);
    expect(panels.selections[1]!.mutation).not.toBe(first.mutation);
  });

  it('registers_before_invoke_so_an_early_reply_settles_each_restore_exactly_once', async () => {
    const panels = new MemoryPanelPort();
    panels.onSelection = (mutation) => panels.emit({
      ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson: mutation.valueJson,
    });
    const app = await mount({ panels, initial: saved({ selected_pr: '"pr"', selected_issue: VALUE }) });
    app.authority();
    expect(panels.selections.map((mutation) => mutation.key)).toEqual(['selected_issue', 'selected_pr']);
    app.authority();
    expect(panels.selections).toHaveLength(2);
  });

  it('live_clear_before_host_load_is_merged_before_any_restore_snapshot_or_write', async () => {
    const state = new DeferredClientStatePort();
    const panels = new MemoryPanelPort();
    const mounting = mount({ state, panels });
    await waitFor(() => expect(state.loads).toContain(HOST_A));
    await waitFor(() => expect(panels.listenerCount()).toBe(1));
    act(() => panels.emit({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE, space: PATH,
      key: 'selected_issue', reason: 'no_setter',
    }));
    expect(state.writes).toHaveLength(0);
    await act(async () => {
      state.resolve(HOST_A, saved());
      state.resolve(HOST_B, defaultClientState());
    });
    const app = await mounting;
    app.authority();
    expect(app.panels.selections).toHaveLength(0);
    const writes = state.writes.filter((write) => write.kind === 'space');
    expect(writes).toHaveLength(1);
    if (writes[0]?.kind !== 'space') throw new Error('no clear replacement');
    expect(writes[0].state.selectionState).toBeUndefined();
  });

  it.each(['transport', 'timeout', 'retirement', 'other operational error'] as const)(
    'never_replays_uncertain_or_retired_work_%s', async (mode) => {
      const { panels, authority, state } = await mount();
      if (mode === 'transport') panels.selectionError = new Error('send failed');
      if (mode === 'timeout') vi.useFakeTimers();
      authority();
      const first = panels.selections[0]!;
      if (mode === 'timeout') await act(async () => vi.advanceTimersByTime(15_001));
      if (mode === 'retirement') act(() => panels.emit({
        kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE,
      }));
      if (mode === 'other operational error') act(() => panels.emit({
        ...first, kind: 'selection_reply', outcome: 'unavailable', code: 'invalid_request',
        message: 'selection is not available',
      }));
      await act(async () => {});
      authority();
      expect(panels.selections).toHaveLength(1);
      expect(state.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
      expect(screen.queryByText('selection dropped')).toBeNull();
    },
  );

  it('a_live_background_clear_removes_only_its_key_and_retired_pushes_cannot_restore_or_clear', async () => {
    const { panels, authority, state } = await mount({ initial: saved({ selected_issue: VALUE, selected_pr: '"pr"' }) });
    authority();
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    act(() => panels.emit({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE, space: PATH,
      key: 'selected_issue', reason: 'no_setter',
    }));
    await act(async () => {});
    const writes = state.writes.filter((write) => write.kind === 'space');
    expect(writes.at(-1)).toMatchObject({ path: PATH, state: { selectionState: { selected_pr: '"pr"' } } });
    expect(writes.at(-1)?.kind === 'space' && writes.at(-1)!.state.selectionState).not.toHaveProperty('selected_issue');
    act(() => panels.emit({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
    act(() => panels.emit({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE, space: PATH,
      key: 'selected_pr', reason: 'no_setter',
    }));
    expect(state.writes.filter((write) => write.kind === 'space')).toHaveLength(writes.length);
  });
});

afterEach(() => vi.useRealTimers());

const HASH = 'ab'.repeat(32);
function summary(panel: string, id: string, announce: Partial<ResultAnnouncement> = {}): PanelSummary {
  return {
    id: panel, title: panel, renderer: 'records', revision: '1' as DecimalU64,
    state: 'validated', error: null, lifetime: 'persistent', createdBy: null,
    plugin: {
      reference: `${panel}@1/list`, kind: { id: `${panel}/list`, hash: HASH }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null },
      announcement: {
        resultId: id as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
        descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 1, errors: 0,
        recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true, ...announce,
      },
    },
  };
}

const definition = (paged = false): JsonObject => ({
  record: { type: 'object', properties: { title: { type: 'string' }, ref: { type: 'object' } } },
  selection: { sets: 'selected_issue', value: '/ref', schema: { type: 'object' } },
  ...(paged ? { paging: { mode: 'append', key: '/ref' } } : {}),
  view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [{ type: 'select', value: '/ref' }] } },
});

function result(panel: string, id: string, records: JsonObject[], extra: Record<string, unknown> = {}): PanelResultContent {
  return {
    space: PATH, panel, resultId: id as DecimalU64, descriptorHash: 'descriptor', kindHash: HASH,
    descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
    result: parseResult({ records, ...extra })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
}

const ROW = { title: 'Selected issue', ref: { id: '7', backend: 'linear' } };
const tileLayout: LayoutSnapshot = {
  space: PATH, layoutRevision: '1' as DecimalU64, readOnly: false, error: null, dropped: null,
  root: { type: 'split', dir: 'h', ratio: 0.5,
    a: { type: 'tile', id: 'left', panels: ['a'], active: 'a' },
    b: { type: 'tile', id: 'right', panels: ['b'], active: 'b' } },
};

function applied(panels: MemoryPanelPort, mutation: SelectionMutation, valueJson: string | null = mutation.valueJson) {
  act(() => panels.emit({ ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson }));
}

async function lists(options: Parameters<typeof mount>[0] = {}, paged = false) {
  const app = await mount({ initial: saved({}), ...options });
  act(() => app.layout.push(HOST_A, tileLayout));
  app.authority(null, true, [summary('a', '10'), summary('b', '20')]);
  await waitFor(() => expect(app.panels.resultSends).toHaveLength(2));
  await act(async () => {
    for (const send of app.panels.resultSends) send.resolve(result(send.panel, send.resultId, [ROW]));
  });
  await act(async () => {
    for (const send of app.panels.kindSends) send.resolve(definition(paged));
  });
  await waitFor(() => expect(screen.getAllByRole('listitem').filter((node) => node.textContent === ROW.title)).toHaveLength(2));
  const row = (panel: string) => within(document.querySelector(`section[data-panel-id="${panel}"]`) as HTMLElement).getByText(ROW.title);
  return { ...app, row };
}

describe('App selection through the existing V4 draw', () => {
  it('pulls_a_reused_offer_after_panels_then_clear_and_reselection_replies_then_old_result_gone', async () => {
    const app = await mount({ initial: saved({}) });
    act(() => app.layout.push(HOST_A, tileLayout));
    app.authority(null, true, [summary('a', '10'), summary('b', '20')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(2));
    const oldPull = app.panels.resultSends.find((send) => send.panel === 'a')!;
    await act(async () => app.panels.resultSends.find((send) => send.panel === 'b')!.resolve(result('b', '20', [ROW])));
    await act(async () => app.panels.kindSends[0]!.resolve(definition()));
    const section = (panel: string) => document.querySelector(`section[data-panel-id="${panel}"]`) as HTMLElement;
    const row = () => within(section('b')).getByText(ROW.title).closest('[role="listitem"]')!;
    fireEvent.click(row());
    applied(app.panels, app.panels.selections[0]!, VALUE);
    fireEvent.keyDown(row(), { key: 'Escape' });
    fireEvent.click(row());
    const reused = summary('a', '10', {
      targetGeneration: '3' as DecimalU64, mark: 'stale', freshPublication: false,
    });
    // The flush announces the replacement before acknowledging either selection or rejecting
    // the pull captured before withdrawal (data_panels_wire.rs's clear/reselection ordering).
    app.authority(null, false, [reused, summary('b', '20')]);
    applied(app.panels, app.panels.selections[1]!);
    applied(app.panels, app.panels.selections[2]!, VALUE);
    expect(app.panels.resultSends).toHaveLength(2);
    await act(async () => oldPull.reject(new PanelRequestError('result_gone', 'the old offer was withdrawn')));
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(3));
    expect(app.panels.resultSends[2]).toMatchObject({ panel: 'a', resultId: '10' });
    expect(section('a').getAttribute('data-view-state')).toBe('loading');
    expect(section('b').getAttribute('data-view-state')).toBe('current');
    app.authority(null, false, [reused, summary('b', '20')]);
    expect(app.panels.resultSends).toHaveLength(3);
    const retained = { ...ROW, title: 'Retained issue' };
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '10', [retained])));
    expect(app.panels.kindSends).toHaveLength(2);
    expect(within(section('a')).queryByText(retained.title)).toBeNull();
    await act(async () => app.panels.kindSends[1]!.resolve(definition()));
    expect(within(section('a')).getByText(retained.title)).toBeTruthy();
    expect(section('a').getAttribute('data-view-state')).toBe('stale');
    expect(app.panels.selections).toHaveLength(3); // Cached reuse is never absence evidence.
    app.authority(null, false, [reused, summary('b', '20')]);
    expect(app.panels.resultSends).toHaveLength(3);
  });

  it('restores_in_byte_order_before_early_gestures_and_never_restores_again_on_tab_switch', async () => {
    const app = await lists({ initial: saved({ selected_pr: '"pr"', selected_issue: VALUE }) });
    expect(app.panels.selections.map((send) => send.key)).toEqual(['selected_issue']);
    fireEvent.click(app.row('a'));
    expect(app.panels.selections).toHaveLength(1);
    applied(app.panels, app.panels.selections[0]!);
    expect(app.panels.selections[1]).toMatchObject({ reason: 'restore', key: 'selected_pr' });
    applied(app.panels, app.panels.selections[1]!);
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture', key: 'selected_issue', valueJson: JSON.stringify(ROW.ref) });
    applied(app.panels, app.panels.selections[2]!, VALUE);
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    app.authority(null, true, [summary('a', '10'), summary('b', '20')]);
    expect(app.panels.selections).toHaveLength(3);
  });

  it('cross_plugin_tiles_mark_structurally_equal_values_and_Escape_uses_the_null_gesture_path', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    const gesture = app.panels.selections[0]!;
    expect(gesture).toMatchObject({ reason: 'gesture', valueJson: JSON.stringify(ROW.ref) });
    applied(app.panels, gesture, VALUE);
    expect(app.row('a').closest('[role="listitem"]')?.getAttribute('aria-current')).toBe('true');
    expect(app.row('b').closest('[role="listitem"]')?.getAttribute('aria-current')).toBe('true');
    fireEvent.click(app.row('b')); // Same value transfers the setting list.
    applied(app.panels, app.panels.selections[1]!, VALUE);
    fireEvent.keyDown(app.row('b').closest('[role="listitem"]')!, { key: 'Escape' });
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture', valueJson: null });
    applied(app.panels, app.panels.selections[2]!);
    expect(app.row('a').closest('[role="listitem"]')?.hasAttribute('aria-current')).toBe(false);
  });

  it('list_error_revokes_sends_and_an_old_correlated_list_cannot_reauthorize_the_replacement_watch', async () => {
    const app = await lists();
    app.authority(PANELS_LOADING);
    fireEvent.click(app.row('a'));
    expect(app.panels.selections).toHaveLength(0);
    app.authority(null, false, [summary('a', '10'), summary('b', '20')]);
    expect(app.panels.selections).toHaveLength(1);
    unavailable(app.panels, app.panels.selections[0]!);
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    act(() => app.panels.emit({
      kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: '1' as DecimalU64,
      list: { ...list(), panels: [summary('a', '10'), summary('b', '20')] },
    }));
    expect(app.panels.selections).toHaveLength(1);
  });

  it('only_semantic_refusal_notifies_and_a_refused_restore_removes_only_its_still_applicable_saved_key', async () => {
    const app = await lists({ initial: saved({ selected_issue: VALUE, selected_pr: '"pr"' }) });
    const restore = app.panels.selections[0]!;
    act(() => app.panels.emit({
      ...restore, kind: 'selection_reply', outcome: 'refused', code: 'unknown_key', message: 'no setter',
    }));
    expect(screen.getByText('selection dropped')).toBeTruthy();
    const writes = app.state.writes.filter((write) => write.kind === 'space');
    expect(writes.at(-1)).toMatchObject({ state: { selectionState: { selected_pr: '"pr"' } } });
    expect(writes.at(-1)?.kind === 'space' && writes.at(-1)!.state.selectionState).not.toHaveProperty('selected_issue');
  });

  it('a_refused_restore_is_dropped_even_when_a_same_key_gesture_queues_and_is_also_refused', async () => {
    const app = await lists({ initial: saved({ selected_issue: VALUE, selected_pr: '"pr"' }) });
    fireEvent.click(app.row('a'));
    expect(app.panels.selections).toHaveLength(1);
    act(() => app.panels.emit({
      ...app.panels.selections[0]!, kind: 'selection_reply', outcome: 'refused',
      code: 'schema_mismatch', message: 'invalid saved value',
    }));
    const writes = () => app.state.writes.filter((write) => write.kind === 'space');
    expect(writes().at(-1)?.state.selectionState).toEqual({ selected_pr: '"pr"' });
    expect(app.panels.selections[1]).toMatchObject({ reason: 'restore', key: 'selected_pr' });
    applied(app.panels, app.panels.selections[1]!);
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture', key: 'selected_issue' });
    act(() => app.panels.emit({
      ...app.panels.selections[2]!, kind: 'selection_reply', outcome: 'refused',
      code: 'schema_mismatch', message: 'invalid gesture value',
    }));
    expect(writes().at(-1)?.state.selectionState).toEqual({ selected_pr: '"pr"' });
    expect(app.row('a').closest('[role="listitem"]')?.hasAttribute('aria-current')).toBe(false);
    expect(screen.getByText('selection dropped')).toBeTruthy();

    act(() => app.panels.emit({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
    await waitFor(() => expect(app.layout.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    app.authority(null, true, [summary('a', '10'), summary('b', '20')], '8' as DecimalU64);
    expect(app.panels.selections.slice(3).map((send) => [send.reason, send.key])).toEqual([['restore', 'selected_pr']]);
  });

  it('an_accepted_gesture_queued_behind_a_refused_restore_writes_only_its_acknowledged_canonical_value', async () => {
    const app = await lists({
      initial: saved({ selected_issue: '{"backend":"linear","id":"0"}', selected_pr: '"pr"' }),
    });
    fireEvent.click(app.row('a'));
    expect(app.panels.selections).toHaveLength(1);
    act(() => app.panels.emit({
      ...app.panels.selections[0]!, kind: 'selection_reply', outcome: 'refused',
      code: 'schema_mismatch', message: 'invalid saved value',
    }));
    applied(app.panels, app.panels.selections[1]!);
    await act(async () => {});
    const writes = () => app.state.writes.filter((write) => write.kind === 'space');
    expect(writes().at(-1)?.state.selectionState).toEqual({ selected_pr: '"pr"' });
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture', key: 'selected_issue' });
    applied(app.panels, app.panels.selections[2]!, VALUE);
    await act(async () => {});
    expect(writes().at(-1)?.state.selectionState).toEqual({ selected_issue: VALUE, selected_pr: '"pr"' });
    expect(app.row('a').closest('[role="listitem"]')?.getAttribute('aria-current')).toBe('true');
  });

  it('a_fresh_pull_announced_before_a_real_click_uses_the_value_and_owner_at_arrival', async () => {
    const app = await lists();
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(3));
    fireEvent.click(app.row('a')); // Old coherent A remains interactive while B is pulled.
    applied(app.panels, app.panels.selections[0]!, VALUE);
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections[1]).toMatchObject({
      reason: 'cleared', valueJson: null, expectedJson: VALUE,
    });
  });

  it('same_value_transfer_to_B_prevents_A_absence_from_clearing_and_reordered_object_keys_match_B', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    fireEvent.click(app.row('b'));
    applied(app.panels, app.panels.selections[1]!, VALUE);
    app.authority(null, false, [summary('a', '11'), summary('b', '21')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(4));
    await act(async () => {
      app.panels.resultSends[2]!.resolve(result('a', '11', []));
      app.panels.resultSends[3]!.resolve(result('b', '21', [{ ...ROW, ref: { backend: 'linear', id: '7' } }]));
    });
    expect(app.panels.selections).toHaveLength(2);
  });

  it('a_refused_gesture_keeps_the_previous_owner_and_future_fresh_absence_can_still_clear_it', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    fireEvent.click(app.row('b'));
    act(() => app.panels.emit({
      ...app.panels.selections[1]!, kind: 'selection_reply', outcome: 'refused',
      code: 'schema_mismatch', message: 'invalid value',
    }));
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections[2]).toMatchObject({ reason: 'cleared', expectedJson: VALUE });
  });

  it('an_append_received_while_the_fresh_base_pull_is_held_is_not_absence_evidence', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    act(() => app.panels.emit({
      kind: 'append', hostId: HOST_A, nativeSession: NATIVE, space: PATH, panel: 'a',
      resultId: '11' as DecimalU64, fromSeq: '0' as DecimalU64, records: [ROW], linesDropped: '0' as DecimalU64,
    }));
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections).toHaveLength(1);
  });

  it.each([
    { name: 'complete whole replacement', clears: true },
    { name: 'complete first page', paged: true, envelope: { page: { next_cursor: null, truncated: false } }, clears: true },
    { name: 'first page with more', paged: true, envelope: { page: { next_cursor: 'next', truncated: false } } },
    { name: 'truncated first page', paged: true, envelope: { page: { next_cursor: null, truncated: true } } },
    { name: 'paged result without page evidence', paged: true },
    { name: 'page metadata on a nonpaged kind', envelope: { page: { next_cursor: null, truncated: false } } },
    { name: 'partial source error', envelope: { errors: [{ source: 'source', code: 'failed', message: 'failed' }] } },
    { name: 'explicit partial', envelope: { outcome: 'partial' } },
    { name: 'capped 1000', announce: { recordsCapped: true, records: 1000 } },
    { name: 'announcement errors', announce: { errors: 1 } },
    { name: 'stream combined pull', appended: '1' },
    { name: 'trimmed pull', linesDropped: '1' },
    { name: 'retained reuse', announce: { freshPublication: false } },
    { name: 'stale publication', announce: { mark: 'stale' as const } },
    { name: 'failed publication', announce: { mark: 'failed' as const } },
  ])('refresh_evidence_$name', async ({ clears, paged, envelope, announce, appended, linesDropped }) => {
    const app = await lists({}, paged);
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    app.authority(null, false, [summary('a', '11', announce), summary('b', '20')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(3));
    const content = result('a', '11', [], envelope);
    if (appended !== undefined) content.appended = appended as DecimalU64;
    if (linesDropped !== undefined) content.linesDropped = linesDropped as DecimalU64;
    await act(async () => app.panels.resultSends[2]!.resolve(content));
    expect(app.panels.selections).toHaveLength(clears ? 2 : 1);
    if (clears) expect(app.panels.selections[1]).toMatchObject({ reason: 'cleared', expectedJson: VALUE });
  });

  it('defers_absence_only_for_the_gesture_already_pending_at_first_arrival', async () => {
    const app = await lists();
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    fireEvent.click(app.row('a'));
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections).toHaveLength(1);
    applied(app.panels, app.panels.selections[0]!, VALUE);
    expect(app.panels.selections[1]).toMatchObject({ reason: 'cleared', expectedJson: VALUE });
  });

  it('a_later_gesture_does_not_inherit_consumed_absence_evidence_across_remount', async () => {
    const app = await lists();
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    fireEvent.click(app.row('b'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    act(() => app.layout.push(HOST_A, tileLayout));
    app.authority(null, true, [summary('a', '11'), summary('b', '20')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(5));
    await act(async () => {
      app.panels.resultSends[3]!.resolve(result('a', '11', []));
      app.panels.resultSends[4]!.resolve(result('b', '20', []));
    });
    await act(async () => {
      for (const send of app.panels.kindSends) send.resolve(definition());
    });
    expect(app.panels.selections).toHaveLength(1);
  });

  it('superseded_offer_and_late_clear_reply_cannot_erase_a_newer_gesture', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    app.authority(null, false, [summary('a', '12'), summary('b', '20')]);
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections).toHaveLength(1);
    await act(async () => app.panels.resultSends[3]!.resolve(result('a', '12', [])));
    expect(app.panels.selections).toHaveLength(2);
    const clear = app.panels.selections[1]!;
    fireEvent.click(app.row('b'));
    applied(app.panels, clear, null);
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture' });
    applied(app.panels, app.panels.selections[2]!, '{"id":"8"}');
    applied(app.panels, clear, null); // Already settled: stale correlation is not a second clear.
    await act(async () => {});
    const writes = app.state.writes.filter((write) => write.kind === 'space');
    expect(writes.at(-1)).toMatchObject({ state: { selectionState: { selected_issue: '{"id":"8"}' } } });
  });
});

describe('complete space replacement coordination', () => {
  async function writingApp() {
    const state = new DeferredClientStatePort();
    state.holdSpaceWrites = true;
    const mounting = mount({ state, terminals: true });
    await waitFor(() => expect(state.loads).toContain(HOST_A));
    await act(async () => {
      state.resolve(HOST_A, {
        ...saved(),
        spaces: { [PATH]: {
          ...emptySpaceState(PATH), activeTerminal: 'term-1' as TermId,
          focusedTile: 'left', activeTabs: { left: 'rec' }, selectionState: { selected_issue: VALUE },
        } },
      });
      state.resolve(HOST_B, {
        ...defaultClientState(),
        spaces: { '/remote': { ...emptySpaceState('/remote'), selectionState: { selected_issue: '"remote"' } } },
      });
    });
    const app = await mounting;
    const entry: PanelSummary = { ...summary('rec', '10'), plugin: null };
    app.panels.autoAnswer({
      rec: {
        space: PATH, id: 'rec', revision: '1' as DecimalU64, renderer: 'records', state: 'validated',
        error: null, source: '',
        descriptor: parseDescriptor({ record_type: 'combine/row@1', columns: [{ id: 'name', label: 'Name', type: 'text' }] }),
        result: parseResult([{ key: 'row', cells: { name: 'A row' } }]),
      },
    });
    act(() => app.layout.push(HOST_A, {
      ...tileLayout, root: { type: 'tile', id: 'left', panels: ['rec'], active: 'rec' },
    }));
    app.authority(null, true, [entry]);
    await waitFor(() => expect(screen.getByRole('separator', { name: 'Resize Name' })).toBeTruthy());
    return { ...app, state };
  }

  const replacements = (state: DeferredClientStatePort) => state.writes.filter((write) =>
    write.kind === 'space' && write.hostId === HOST_A && write.path === PATH);
  const chooseDeploy = () => fireEvent.click(document.querySelector('[data-term-id="term-2"] button')!);
  const resize = () => fireEvent.keyDown(screen.getByRole('separator', { name: 'Resize Name' }), { key: 'ArrowRight' });

  it('a_held_terminal_replacement_coalesces_debounced_view_state_and_a_background_clear_even_after_failure', async () => {
    const app = await writingApp();
    chooseDeploy();
    expect(replacements(app.state)).toHaveLength(1);
    expect(replacements(app.state)[0]).toMatchObject({ state: { activeTerminal: 'term-2', selectionState: { selected_issue: VALUE } } });
    resize();
    await act(() => new Promise((resolve) => setTimeout(resolve, 600)));
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    act(() => app.panels.emit({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE,
      space: PATH, key: 'selected_issue', reason: 'schema_changed',
    }));
    expect(replacements(app.state)).toHaveLength(1);
    await act(async () => app.state.spaceCompletions[0]!.reject(new Error('first save failed')));
    expect(replacements(app.state)).toHaveLength(2);
    const latest = replacements(app.state)[1];
    expect(latest).toMatchObject({
      state: {
        activeTerminal: 'term-2', focusedTile: 'left', activeTabs: { left: 'rec' },
        viewState: { rec: { table: { widths: { name: expect.any(Number) } } } },
      },
    });
    if (latest?.kind !== 'space') throw new Error('no latest replacement');
    expect(latest.state.selectionState).toBeUndefined();
    await act(async () => app.state.spaceCompletions[1]!.resolve());
    expect(replacements(app.state)).toHaveLength(2);
  });

  it('a_held_restore_refusal_save_does_not_overwrite_new_terminal_and_view_fields', async () => {
    const app = await writingApp();
    const restore = app.panels.selections[0]!;
    act(() => app.panels.emit({
      ...restore, kind: 'selection_reply', outcome: 'refused', code: 'unknown_key', message: 'no setter',
    }));
    expect(replacements(app.state)).toHaveLength(1);
    chooseDeploy();
    resize();
    await act(() => new Promise((resolve) => setTimeout(resolve, 600)));
    expect(replacements(app.state)).toHaveLength(1);
    // A separate host's write can complete before this one; neither completion restores a snapshot.
    act(() => app.panels.emit({
      kind: 'selection_cleared', hostId: HOST_B, nativeSession: '19' as DecimalU64,
      space: '/remote', key: 'selected_issue', reason: 'no_setter',
    }));
    expect(app.state.spaceCompletions).toHaveLength(2);
    await act(async () => app.state.spaceCompletions[1]!.resolve());
    await act(async () => app.state.spaceCompletions[0]!.resolve());
    expect(replacements(app.state)).toHaveLength(2);
    const latest = replacements(app.state)[1];
    if (latest?.kind !== 'space') throw new Error('no latest replacement');
    expect(latest.state.activeTerminal).toBe('term-2');
    expect(latest.state.selectionState).toBeUndefined();
    expect(latest.state.viewState).toHaveProperty('rec.table.widths.name');
    await act(async () => app.state.spaceCompletions[2]!.resolve());
    expect(replacements(app.state)).toHaveLength(2);
  });
});
