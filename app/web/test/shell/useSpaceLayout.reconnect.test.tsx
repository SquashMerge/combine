import { act, renderHook } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { HostsSnapshot } from '../../src/model/hosts';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { PANELS_LOADING, type PanelList, type PanelsEvent } from '../../src/model/panels';
import type { SpaceKey } from '../../src/model/space';
import { useSpaceLayout } from '../../src/shell/useSpaceLayout';
import { pagedSummary, PANEL } from '../fixtures/paging';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const dropped = { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1000 } as const;
const ONE: SpaceKey = { hostId: HOST_A, path: '/src/one' };

function hosts(up = true): HostsSnapshot {
  return snapshot([host('mac', HOST_A, up ? connected : dropped, [space(HOST_A, '/src/one'), space(HOST_A, '/src/two')])]);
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

const listEvent = (path: string, l: PanelList = list(path), hostId: HostId = HOST_A, session = '1', request = '1'): PanelsEvent => ({
  kind: 'list', nativeSession: session as DecimalU64,
  hostId,
  request: request as DecimalU64,
  list: l,
});

function mount(layoutPort: MemoryLayoutPort, panelPort: MemoryPanelPort) {
  return renderHook(
    (props: { hosts: HostsSnapshot; selected: SpaceKey | null }) =>
      useSpaceLayout(layoutPort, props.hosts, props.selected, () => 't-new', panelPort),
    { initialProps: { hosts: hosts(), selected: ONE as SpaceKey | null } },
  );
}

const settle = () => act(() => Promise.resolve());
const loading = (path: string): PanelsEvent => listEvent(path, list(path, PANELS_LOADING));

describe('useSpaceLayout after a reconnect', () => {
  it('retires the old attempt slot before rendering and admits a fresh offer only under the new watch', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    const base = '10' as DecimalU64;
    const offer = { base, tail: base, cursor: 'next' };
    const panels = { ...list(ONE.path), panels: [pagedSummary(base)] };
    act(() => panelPort.emit(listEvent(ONE.path, panels)));
    const initial = view.result.current.pageAttempts!.get(PANEL)!;
    expect(initial.canAuto(offer)).toBe(true);
    act(() => {
      panelPort.emit({ kind: 'disconnected', hostId: HOST_A, nativeSession: '1' as DecimalU64 });
      expect(initial.isLive()).toBe(false);
      expect(initial.canAuto(offer)).toBe(false);
      initial.record(offer);
    });
    await settle();
    act(() => panelPort.emit(listEvent(ONE.path, panels, HOST_A, '2', '1')));
    expect(view.result.current.pageAttempts).toBeNull();
    act(() => panelPort.emit(listEvent(ONE.path, panels, HOST_A, '2', '2')));
    const replacement = view.result.current.pageAttempts!.get(PANEL)!;
    expect(replacement).not.toBe(initial);
    expect(replacement.isLive()).toBe(true);
    expect(replacement.canAuto(offer)).toBe(true);
    expect(initial.canAuto(offer)).toBe(false);
  });

  it('a_loading_list_after_a_reconnect_keeps_the_last_list', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(listEvent('/src/one', list('/src/one', null, ['a', 'b']))));
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    await settle();
    expect(view.result.current.panels).toMatchObject({ session: 1, connected: false });
    act(() => panelPort.emit(listEvent('/src/one', list('/src/one', PANELS_LOADING), HOST_A, '2', '2')));
    expect(view.result.current.panels?.list?.panels.map((panel) => panel.id)).toEqual(['a', 'b']);
    expect(view.result.current.panels).toMatchObject({ session: 1, connected: false });
    act(() => panelPort.emit(listEvent('/src/one', list('/src/one', null, ['c']), HOST_A, '2', '2')));
    expect(view.result.current.panels).toMatchObject({ session: 1, connected: true });
    expect(view.result.current.panels?.list?.panels.map((panel) => panel.id)).toEqual(['c']);
  });

  it('a_loading_list_with_no_list_held_reads_as_null', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    act(() => panelPort.emit(loading('/src/one')));
    expect(view.result.current.panels).toMatchObject({ session: 0, connected: true, list: null, authoritative: false });
  });

  it('only_a_fresh_complete_error_free_list_is_authoritative', async () => {
    const panelPort = new MemoryPanelPort();
    const view = mount(new MemoryLayoutPort(), panelPort);
    await settle();
    const authoritative = () => view.result.current.panels?.authoritative;
    act(() => panelPort.emit(listEvent('/src/one', list('/src/one', null, ['a', 'b']))));
    expect(authoritative()).toBe(true);
    // A loading list on a live connection keeps the list shown but not for pruning.
    act(() => panelPort.emit(loading('/src/one')));
    expect(view.result.current.panels).toMatchObject({ connected: true, authoritative: false });
    expect(view.result.current.panels?.list?.panels.map((panel) => panel.id)).toEqual(['a', 'b']);
    act(() => panelPort.emit(listEvent('/src/one', list('/src/one', null, ['a', 'b']))));
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    await settle();
    expect(authoritative()).toBe(false);
    act(() => panelPort.emit(loading('/src/one')));
    expect(authoritative()).toBe(false);
    const failed: PanelList = { ...list('/src/one', null, ['a']), error: 'cannot list the scratch panels' };
    act(() => panelPort.emit(listEvent('/src/one', failed, HOST_A, '2', '2')));
    expect(view.result.current.panels).toMatchObject({ connected: true, authoritative: false });
    act(() => panelPort.emit(listEvent('/src/one', list('/src/one', null, ['a']), HOST_A, '2', '2')));
    expect(authoritative()).toBe(true);
  });
});
