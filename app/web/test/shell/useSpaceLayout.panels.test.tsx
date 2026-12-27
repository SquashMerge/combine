import { act, renderHook } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { HostsSnapshot } from '../../src/model/hosts';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import { PANELS_LOADING, type PanelList, type PanelsEvent, type SpacePlugins } from '../../src/model/panels';
import type { SpaceKey } from '../../src/model/space';
import { useSpaceLayout } from '../../src/shell/useSpaceLayout';
import { pagedSummary, PANEL } from '../fixtures/paging';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const dropped = { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1000 } as const;
const ONE: SpaceKey = { hostId: HOST_A, path: '/src/one' };

function hosts(up = true): HostsSnapshot {
  return snapshot([host('mac', HOST_A, up ? connected : dropped, [space(HOST_A, '/src/one'), space(HOST_A, '/src/two')])]);
}

function layout(path: string): LayoutSnapshot {
  return {
    space: path,
    layoutRevision: '1' as DecimalU64,
    tabs: oneTab({ type: 'tile', id: 't1', panels: [], active: null }),
    readOnly: false,
    error: null,
    dropped: null,
  };
}

function list(path: string, error: string | null = null, ids: string[] = ['a']): PanelList {
  return {
    space: path,
    panels: error === null ? ids.map((id) => ({ id, title: null, renderer: 'markdown', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent' })) : [],
    closedPanels: [],
    skipped: [],
    error,
  };
}

const listEvent = (path: string, l: PanelList = list(path), hostId: HostId = HOST_A): Extract<PanelsEvent, { kind: 'list' }> => ({
  kind: 'list', nativeSession: '1' as DecimalU64,
  hostId,
  request: null,
  list: l,
});

function listing(path: string, release = '1.0.0'): SpacePlugins {
  return {
    space: path,
    plugins: [
      {
        name: 'gh',
        major: 1,
        release,
        scope: 'host',
        description: null,
        availability: 'available',
        message: null,
        types: [],
      },
    ],
    skipped: [],
    settings: { state: 'missing', values: new Map(), reason: null },
  };
}

const pluginsEvent = (path: string, l: SpacePlugins = listing(path), hostId: HostId = HOST_A): PanelsEvent => ({
  kind: 'space_plugins',
  hostId,
  request: null,
  plugins: l,
});

function mount(layoutPort: MemoryLayoutPort, panelPort: MemoryPanelPort | undefined) {
  return renderHook(
    (props: { hosts: HostsSnapshot; selected: SpaceKey | null }) =>
      useSpaceLayout(layoutPort, props.hosts, props.selected, () => 't-new', panelPort),
    { initialProps: { hosts: hosts(), selected: ONE as SpaceKey | null } },
  );
}

const settle = () => act(() => Promise.resolve());

describe('useSpaceLayout panels', () => {
  it('has no panels without a panel port', async () => {
    const view = mount(new MemoryLayoutPort(), undefined);
    await settle();
    expect(view.result.current.panels).toBeNull();
  });

  it('no_watch_before_the_panels_listener', async () => {
    const layoutPort = new MemoryLayoutPort();
    const panelPort = new MemoryPanelPort();
    let open = (): void => {};
    panelPort.listenGate = new Promise<void>((resolve) => {
      open = resolve;
    });
    const view = mount(layoutPort, panelPort);
    await settle();
    expect(layoutPort.listenerCount()).toBe(1);
    expect(layoutPort.calls).toEqual([]);
    await act(async () => open());
    expect(layoutPort.calls).toEqual([{ kind: 'watch', hostId: HOST_A, space: '/src/one' }]);
    expect(view.result.current.panels).toEqual({ session: 0, connected: false, list: null, authoritative: false });
  });

  it('holds the watched space list and marks it connected', async () => {
    const layoutPort = new MemoryLayoutPort();
    const panelPort = new MemoryPanelPort();
    const view = mount(layoutPort, panelPort);
    await settle();
    act(() => layoutPort.push(HOST_A, layout('/src/one')));
    act(() => panelPort.emit(listEvent('/src/one')));
    expect(view.result.current.panels).toMatchObject({ connected: true, list: { space: '/src/one' } });
  });

  it('owns attempts only for listed eligible panels, retaining them through partial but not authoritative removal', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    const base = '10' as DecimalU64;
    const offer = { base, tail: base, cursor: 'next' };
    const complete = listEvent(ONE.path, { ...list(ONE.path), panels: [...list(ONE.path).panels, pagedSummary(base)] });
    act(() => panelPort.emit(complete)); // Not yet correlated to an accepted watch.
    expect(view.result.current.pageAttempts).toBeNull();
    act(() => panelPort.emit({ ...complete, request: '1' as DecimalU64 }));
    expect([...view.result.current.pageAttempts!.keys()]).toEqual([PANEL]);
    const slot = view.result.current.pageAttempts!.get(PANEL)!;
    expect(slot.canAuto(offer)).toBe(true);
    slot.record(offer);
    act(() => panelPort.emit(listEvent(ONE.path, list(ONE.path, 'partial'))));
    expect(view.result.current.pageAttempts?.get(PANEL)).toBe(slot);
    act(() => panelPort.emit(complete));
    expect(slot.canAuto(offer)).toBe(false);
    expect(view.result.current.pageAttempts?.get(PANEL)).toBe(slot);

    act(() => panelPort.emit(listEvent(ONE.path)));
    expect(view.result.current.pageAttempts?.has(PANEL)).toBe(false);
    act(() => panelPort.emit(complete));
    const replacement = view.result.current.pageAttempts!.get(PANEL)!;
    expect(replacement).not.toBe(slot);
    expect(replacement.canAuto(offer)).toBe(true);
    expect(slot.canAuto({ ...offer, cursor: 'another' })).toBe(false);
  });

  it('a_loading_list_counts_as_no_list', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(listEvent('/src/one', list('/src/one', PANELS_LOADING))));
    expect(view.result.current.panels).toMatchObject({ session: 0, connected: true, list: null, authoritative: false });
    act(() => panelPort.emit(listEvent('/src/one')));
    expect(view.result.current.panels?.list?.panels).toHaveLength(1);
  });

  it('other_spaces_are_ignored', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(listEvent('/src/two')));
    act(() => panelPort.emit(listEvent('/src/one', list('/src/one'), 'other-host' as HostId)));
    expect(view.result.current.panels).toEqual({ session: 0, connected: false, list: null, authoritative: false });
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: 'other-host' }));
    expect(view.result.current.panels?.session).toBe(0);
  });

  it('an_append_leaves_the_list_and_the_session_alone', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(listEvent('/src/one')));
    const before = view.result.current.panels;
    act(() => panelPort.emitAppend(HOST_A, '/src/one', 'a', '3' as DecimalU64, '0' as DecimalU64, [{ text: 'x' }]));
    expect(view.result.current.panels).toEqual(before);
    expect(view.result.current.panels?.list?.space).toBe('/src/one');
  });

  it('a_disconnect_bumps_the_session_and_keeps_the_list', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(listEvent('/src/one')));
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    expect(view.result.current.panels).toMatchObject({ session: 1, connected: false, list: { space: '/src/one' } });
    view.rerender({ hosts: hosts(false), selected: ONE });
    expect(view.result.current.panels).toMatchObject({ session: 1, connected: false, list: { space: '/src/one' } });
    view.rerender({ hosts: hosts(true), selected: ONE });
    await settle();
    expect(view.result.current.panels).toMatchObject({ connected: false, list: { space: '/src/one' } });
    act(() => panelPort.emit({
      ...listEvent('/src/one', list('/src/one', null, ['a', 'b'])), nativeSession: '2' as DecimalU64,
    }));
    expect(view.result.current.panels).toMatchObject({ session: 1, connected: true });
    expect(view.result.current.panels?.list?.panels).toHaveLength(2);
  });

  it('starts empty on another space and is null with nothing selected', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(listEvent('/src/one')));
    view.rerender({ hosts: hosts(), selected: { hostId: HOST_A, path: '/src/two' } });
    await settle();
    expect(view.result.current.panels).toEqual({ session: 0, connected: false, list: null, authoritative: false });
    view.rerender({ hosts: hosts(), selected: null });
    expect(view.result.current.panels).toBeNull();
  });

  it('currentPanels returns a list delivered before the next render', async () => {
    const layoutPort = new MemoryLayoutPort();
    const panelPort = new MemoryPanelPort();
    const view = mount(layoutPort, panelPort);
    await settle();
    act(() => layoutPort.push(HOST_A, layout('/src/one')));
    act(() => panelPort.emit(listEvent('/src/one')));
    const rendered = view.result.current;
    expect(rendered.currentPanels(ONE)?.panels.map((panel) => panel.id)).toEqual(['a']);
    expect(rendered.currentSnapshot(ONE)?.space).toBe('/src/one');
    // Delivered outside act, so React has not rendered it when the getters are read.
    const reactEnvironment = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    reactEnvironment.IS_REACT_ACT_ENVIRONMENT = false;
    try {
      panelPort.emit(listEvent('/src/one', list('/src/one', null, ['a', 'b'])));
      layoutPort.push(HOST_A, { ...layout('/src/one'), layoutRevision: '2' as DecimalU64, readOnly: true });
    } finally {
      reactEnvironment.IS_REACT_ACT_ENVIRONMENT = true;
    }
    expect(view.result.current.panels?.list?.panels).toHaveLength(1);
    expect(rendered.currentPanels(ONE)?.panels.map((panel) => panel.id)).toEqual(['a', 'b']);
    expect(rendered.currentSnapshot(ONE)?.readOnly).toBe(true);
    expect(rendered.currentPanels({ hostId: HOST_A, path: '/src/two' })).toBeNull();
    expect(rendered.currentSnapshot({ hostId: HOST_A, path: '/src/two' })).toBeNull();
  });

  it('currentPanels and currentSnapshot are null after a disconnect', async () => {
    const layoutPort = new MemoryLayoutPort();
    const panelPort = new MemoryPanelPort();
    const view = mount(layoutPort, panelPort);
    await settle();
    act(() => layoutPort.push(HOST_A, layout('/src/one')));
    act(() => panelPort.emit(listEvent('/src/one')));
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    expect(view.result.current.currentPanels(ONE)).toBeNull();
    expect(view.result.current.currentSnapshot(ONE)).toBeNull();
  });

  it('holds the watched space plugin listing', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    expect(view.result.current.plugins).toBeNull();
    act(() => panelPort.emit(pluginsEvent('/src/one')));
    expect(view.result.current.plugins?.plugins[0]?.release).toBe('1.0.0');
    act(() => panelPort.emit(pluginsEvent('/src/one', listing('/src/one', '1.1.0'))));
    expect(view.result.current.plugins?.plugins[0]?.release).toBe('1.1.0');
  });

  it('ignores a listing for another space or host', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(pluginsEvent('/src/two')));
    act(() => panelPort.emit(pluginsEvent('/src/one', listing('/src/one'), 'other-host' as HostId)));
    expect(view.result.current.plugins).toBeNull();
  });

  it('has no listing without a panel port', async () => {
    const view = mount(new MemoryLayoutPort(), undefined);
    await settle();
    expect(view.result.current.plugins).toBeNull();
    expect(view.result.current.currentPlugins(ONE)).toBeNull();
  });

  it('drops the listing on a disconnect and on another space', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(pluginsEvent('/src/one')));
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    expect(view.result.current.plugins).toBeNull();
    expect(view.result.current.currentPlugins(ONE)).toBeNull();
    act(() => panelPort.emit(pluginsEvent('/src/one')));
    expect(view.result.current.plugins).not.toBeNull();
    view.rerender({ hosts: hosts(), selected: { hostId: HOST_A, path: '/src/two' } });
    await settle();
    expect(view.result.current.plugins).toBeNull();
    view.rerender({ hosts: hosts(), selected: null });
    expect(view.result.current.plugins).toBeNull();
  });

  it('currentPlugins returns a listing delivered before the next render', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(pluginsEvent('/src/one')));
    const rendered = view.result.current;
    const reactEnvironment = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    reactEnvironment.IS_REACT_ACT_ENVIRONMENT = false;
    try {
      panelPort.emit(pluginsEvent('/src/one', listing('/src/one', '2.0.0')));
    } finally {
      reactEnvironment.IS_REACT_ACT_ENVIRONMENT = true;
    }
    expect(rendered.currentPlugins(ONE)?.plugins[0]?.release).toBe('2.0.0');
    expect(rendered.currentPlugins({ hostId: HOST_A, path: '/src/two' })).toBeNull();
  });
});

describe('the view behind Reviews', () => {
  const reviews = (path: string): PanelsEvent => ({
    kind: 'changes_reviews', hostId: HOST_A, nativeSession: '1' as DecimalU64,
    reviews: { space: path, branch: null, view: null, worktrees: [], error: { code: 'x', message: 'no', line: null, column: null, snippet: null } },
  });

  it('is the watched space\'s, and each new watch starts with none', async () => {
    const layoutPort = new MemoryLayoutPort();
    const panelPort = new MemoryPanelPort();
    const view = mount(layoutPort, panelPort);
    await settle();
    act(() => panelPort.emit(reviews('/src/two')));
    expect(view.result.current.reviews).toBeNull();
    act(() => panelPort.emit(reviews('/src/one')));
    expect(view.result.current.reviews?.space).toBe('/src/one');
    // The host says nothing of a space without a view, so coming back must not show the old one.
    view.rerender({ hosts: hosts(), selected: { hostId: HOST_A, path: '/src/two' } });
    await settle();
    view.rerender({ hosts: hosts(), selected: ONE });
    await settle();
    expect(view.result.current.reviews).toBeNull();
  });

  it('is forgotten over a reconnect', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(reviews('/src/one')));
    view.rerender({ hosts: hosts(false), selected: ONE });
    await settle();
    view.rerender({ hosts: hosts(), selected: ONE });
    await settle();
    expect(view.result.current.reviews).toBeNull();
  });
});
