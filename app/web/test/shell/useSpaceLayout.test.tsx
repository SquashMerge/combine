import { act, renderHook, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { HostsSnapshot } from '../../src/model/hosts';
import { type DecimalU64, type HostId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import { STALE_NOTICE } from '../../src/model/layoutQueue';
import type { SpaceKey } from '../../src/model/space';
import { MOVE_TOO_LARGE_NOTICE } from '../../src/model/tileDrop';
import { useSpaceLayout } from '../../src/shell/useSpaceLayout';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { HOST_A, HOST_B, host, snapshot, space } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const dropped = { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1000 } as const;

function hosts(a: 'up' | 'down' = 'up'): HostsSnapshot {
  return snapshot([
    host('mac', HOST_A, a === 'up' ? connected : dropped, [
      space(HOST_A, '/src/one'),
      space(HOST_A, '/src/two'),
    ]),
    host('mini', HOST_B, connected, [space(HOST_B, '/src/three')]),
  ]);
}

const key = (hostId: HostId, path: string): SpaceKey => ({ hostId, path });

function layout(path: string, revision = '1', readOnly = false): LayoutSnapshot {
  return {
    space: path,
    layoutRevision: revision as DecimalU64,
    tabs: oneTab({ type: 'tile', id: 't1', panels: [], active: null }),
    readOnly,
    error: null,
    dropped: null,
  };
}

function mount(port: MemoryLayoutPort, initialHosts = hosts(), initial: SpaceKey | null = null) {
  return renderHook(
    (props: { hosts: HostsSnapshot; selected: SpaceKey | null }) =>
      useSpaceLayout(port, props.hosts, props.selected, () => 't-new'),
    { initialProps: { hosts: initialHosts, selected: initial } },
  );
}

/** Lets the hook's asynchronous listener registration finish, so its first watch goes out. */
const settle = () => act(() => Promise.resolve());

describe('useSpaceLayout', () => {
  it("switching to another host's space unwatches the previous host", async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await settle();
    view.rerender({ hosts: hosts(), selected: key(HOST_B, '/src/three') });
    await waitFor(() => expect(port.calls).toHaveLength(3));
    expect(port.calls).toEqual([
      { kind: 'watch', hostId: HOST_A, space: '/src/one' },
      { kind: 'unwatch', hostId: HOST_A },
      { kind: 'watch', hostId: HOST_B, space: '/src/three' },
    ]);
  });

  it('same-host switch sends only watch_layout', async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await settle();
    view.rerender({ hosts: hosts(), selected: key(HOST_A, '/src/two') });
    expect(port.calls).toEqual([
      { kind: 'watch', hostId: HOST_A, space: '/src/one' },
      { kind: 'watch', hostId: HOST_A, space: '/src/two' },
    ]);
  });

  it('clearing selection unwatches the previous host', async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await settle();
    view.rerender({ hosts: hosts(), selected: null });
    expect(port.calls).toEqual([
      { kind: 'watch', hostId: HOST_A, space: '/src/one' },
      { kind: 'unwatch', hostId: HOST_A },
    ]);
  });

  it('rewatches selected space after reconnect', async () => {
    const port = new MemoryLayoutPort();
    port.unwatchError = 'not connected';
    const selected = key(HOST_A, '/src/one');
    const view = mount(port, hosts(), selected);
    await settle();
    view.rerender({ hosts: hosts('down'), selected });
    view.rerender({ hosts: hosts('up'), selected });
    expect(port.calls).toEqual([
      { kind: 'watch', hostId: HOST_A, space: '/src/one' },
      { kind: 'unwatch', hostId: HOST_A },
      { kind: 'watch', hostId: HOST_A, space: '/src/one' },
    ]);
  });

  it('ignores a not connected error on unwatch but reports others', async () => {
    const port = new MemoryLayoutPort();
    port.unwatchError = 'not connected';
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    view.rerender({ hosts: hosts(), selected: null });
    await act(() => Promise.resolve());
    expect(view.result.current.error).toBeNull();
    port.unwatchError = 'boom';
    view.rerender({ hosts: hosts(), selected: key(HOST_A, '/src/one') });
    view.rerender({ hosts: hosts(), selected: null });
    await waitFor(() => expect(view.result.current.error).toBe('boom'));
  });

  it('does not watch a space on a host that is not connected', async () => {
    const port = new MemoryLayoutPort();
    mount(port, hosts('down'), key(HOST_A, '/src/one'));
    await settle();
    expect(port.calls).toEqual([]);
  });

  it('unwatches and unsubscribes on unmount', async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    view.unmount();
    expect(port.listenerCount()).toBe(0);
    expect(port.calls.at(-1)).toEqual({ kind: 'unwatch', hostId: HOST_A });
  });

  it('keeps snapshots for the watched space and marks it read-only', async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    act(() => port.push(HOST_A, layout('/src/two', '9')));
    expect(view.result.current.snapshot).toBeNull();
    act(() => port.push(HOST_B, layout('/src/one', '9')));
    expect(view.result.current.snapshot).toBeNull();
    act(() => port.push(HOST_A, layout('/src/one', '5', true)));
    expect(view.result.current.snapshot?.layoutRevision).toBe('5');
    expect([...view.result.current.readOnlySpaces]).toEqual([`${HOST_A}:/src/one`]);
    act(() => port.push(HOST_A, layout('/src/one', '4', true)));
    expect(view.result.current.snapshot?.layoutRevision).toBe('5');
    act(() => port.emit({ kind: 'disconnected', hostId: HOST_A }));
    expect(view.result.current.snapshot).toBeNull();
    expect([...view.result.current.readOnlySpaces]).toEqual([`${HOST_A}:/src/one`]);
    act(() => port.push(HOST_A, layout('/src/one', '6')));
    expect(view.result.current.readOnlySpaces.size).toBe(0);
  });

  it('sends a split through the queue against the held revision', async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    act(() => port.push(HOST_A, layout('/src/one', '5')));
    act(() => view.result.current.split('t1', 'h'));
    await waitFor(() => expect(port.calls.at(-1)?.kind).toBe('mutate'));
    const call = port.calls.at(-1);
    expect(call?.kind === 'mutate' && call.baseLayoutRevision).toBe('5');
    expect(call?.kind === 'mutate' && call.ops[0]?.op).toBe('split_tile');
  });

  it('split returns the new tile ID, or null with no watch', async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    act(() => port.push(HOST_A, layout('/src/one', '5')));
    let tile: string | null = null;
    act(() => {
      tile = view.result.current.split('t1', 'h');
    });
    expect(tile).toBe('t-new');
    view.rerender({ hosts: hosts(), selected: null });
    act(() => {
      tile = view.result.current.split('t1', 'h');
    });
    expect(tile).toBeNull();
  });

  async function watching() {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    act(() => port.push(HOST_A, layout('/src/one', '5'), '1' as DecimalU64));
    const mutates = () => port.calls.filter((call) => call.kind === 'mutate');
    return { port, view, mutates };
  }

  it('sends the exact split and close ops, one at a time, released by reply snapshots', async () => {
    const { port, view, mutates } = await watching();
    act(() => {
      view.result.current.split('t1', 'v');
      view.result.current.close('t1');
    });
    await waitFor(() => expect(mutates()).toHaveLength(1));
    expect(mutates()[0]).toMatchObject({
      hostId: HOST_A,
      space: '/src/one',
      baseLayoutRevision: '5',
      ops: [{ op: 'split_tile', tile: 't1', dir: 'v', newTile: 't-new', ratio: 0.5, panel: null }],
    });
    act(() => port.push(HOST_A, layout('/src/one', '6'), '2' as DecimalU64));
    await waitFor(() => expect(mutates()).toHaveLength(2));
    expect(mutates()[1]).toMatchObject({
      baseLayoutRevision: '6',
      ops: [{ op: 'close_tile', tile: 't1' }],
    });
  });

  it('resends at the new base after stale_layout and a newer push', async () => {
    const { port, view, mutates } = await watching();
    act(() => view.result.current.close('t1'));
    await waitFor(() => expect(mutates()).toHaveLength(1));
    act(() => port.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'stale_layout', message: 'stale' }));
    expect(mutates()).toHaveLength(1);
    act(() => port.push(HOST_A, layout('/src/one', '6')));
    await waitFor(() => expect(mutates()).toHaveLength(2));
    expect(mutates()[1]).toMatchObject({ baseLayoutRevision: '6', ops: [{ op: 'close_tile', tile: 't1' }] });
  });

  it('shows an invalid_request message as the notice', async () => {
    const { port, view, mutates } = await watching();
    act(() => view.result.current.close('t1'));
    await waitFor(() => expect(mutates()).toHaveLength(1));
    act(() => port.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'invalid_request', message: 'no such tile' }));
    expect(view.result.current.notice).toBe('no such tile');
  });

  it('a disconnect drops queued intents', async () => {
    const { port, view, mutates } = await watching();
    act(() => {
      view.result.current.close('t1');
      view.result.current.close('t1');
    });
    await waitFor(() => expect(mutates()).toHaveLength(1));
    act(() => port.emit({ kind: 'disconnected', hostId: HOST_A }));
    act(() => port.push(HOST_A, layout('/src/one', '6'), '2' as DecimalU64));
    await act(() => Promise.resolve());
    expect(mutates()).toHaveLength(1);
  });

  it('reports a watch error that arrives before the watch resolves', async () => {
    const port = new MemoryLayoutPort();
    let open = () => undefined as void;
    port.watchGate = new Promise<void>((resolve) => {
      open = resolve;
    });
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    act(() => port.emit({ kind: 'error', hostId: HOST_A, request: '1' as DecimalU64, code: 'unknown_space', message: 'no such space' }));
    expect(view.result.current.error).toBeNull();
    await act(async () => open());
    expect(view.result.current.error).toBe('no such space');
  });

  it("does not take another request's error for the watch's before the watch resolves", async () => {
    const port = new MemoryLayoutPort();
    let open = () => undefined as void;
    port.watchGate = new Promise<void>((resolve) => {
      open = resolve;
    });
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    act(() => port.emit({ kind: 'error', hostId: HOST_A, request: '7' as DecimalU64, code: 'invalid_request', message: 'not the watch' }));
    await act(async () => open());
    expect(view.result.current.error).toBeNull();
  });

  function gateListener(port: MemoryLayoutPort): () => Promise<void> {
    let release = () => undefined as void;
    port.listenGate = new Promise<void>((resolve) => {
      release = resolve;
    });
    return () => act(async () => release());
  }

  it('waits for the event listener before the first watch, so an immediate reply is held', async () => {
    const port = new MemoryLayoutPort();
    const release = gateListener(port);
    port.onWatch = (hostId, space, request) => port.push(hostId, layout(space, '3'), request);
    const view = mount(port, hosts(), null);
    view.rerender({ hosts: hosts(), selected: key(HOST_A, '/src/one') });
    await settle();
    await release();
    await waitFor(() => expect(view.result.current.snapshot?.layoutRevision).toBe('3'));
    expect(port.calls).toEqual([{ kind: 'watch', hostId: HOST_A, space: '/src/one' }]);
    act(() => view.result.current.split('t1', 'h'));
    await waitFor(() => expect(port.calls.at(-1)?.kind).toBe('mutate'));
    const call = port.calls.at(-1);
    expect(call?.kind === 'mutate' && call.baseLayoutRevision).toBe('3');
  });

  it('sends only the latest selection once a pending listener registers', async () => {
    const port = new MemoryLayoutPort();
    const release = gateListener(port);
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    view.rerender({ hosts: hosts(), selected: key(HOST_A, '/src/two') });
    view.rerender({ hosts: hosts(), selected: key(HOST_B, '/src/three') });
    await settle();
    expect(port.calls).toEqual([]);
    await release();
    expect(port.calls).toEqual([{ kind: 'watch', hostId: HOST_B, space: '/src/three' }]);
  });

  it('sends no watch when selection is cleared before a pending listener registers', async () => {
    const port = new MemoryLayoutPort();
    const release = gateListener(port);
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    view.rerender({ hosts: hosts(), selected: null });
    await release();
    expect(port.calls).toEqual([]);
  });

  it('sends no watch and drops the listener when unmounted before it registers', async () => {
    const port = new MemoryLayoutPort();
    const release = gateListener(port);
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    view.unmount();
    await release();
    expect(port.calls).toEqual([]);
    expect(port.listenerCount()).toBe(0);
  });
});

describe('useSpaceLayout panel ops', () => {
  it('addPanelTo and removePanel send the exact ops', async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    act(() => port.push(HOST_A, layout('/src/one', '5'), '1' as DecimalU64));
    act(() => view.result.current.addPanelTo('notes', 't1'));
    await waitFor(() => expect(port.calls.filter((c) => c.kind === 'mutate')).toHaveLength(1));
    act(() => port.push(HOST_A, layout('/src/one', '6'), '2' as DecimalU64));
    act(() => view.result.current.removePanel('notes', 't1'));
    await waitFor(() => expect(port.calls.filter((c) => c.kind === 'mutate')).toHaveLength(2));
    const ops = port.calls.flatMap((c) => (c.kind === 'mutate' ? [c.ops] : []));
    expect(ops).toEqual([
      [{ op: 'add_panel', panel: 'notes', tile: 't1' }],
      [{ op: 'remove_panel', panel: 'notes', tile: 't1' }],
    ]);
  });
});

describe('useSpaceLayout move in another layout tab', () => {
  it('a move within a later tab is planned in that tab', async () => {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await waitFor(() => expect(port.calls).toHaveLength(1));
    const tabs = [
      ...oneTab({ type: 'tile', id: 'first', panels: [], active: null }),
      {
        id: 'lt-1',
        name: null,
        root: {
          type: 'split' as const,
          dir: 'h' as const,
          ratio: 0.5,
          a: { type: 'tile' as const, id: 'S', panels: ['a', 'b'], active: 'a' },
          b: { type: 'tile' as const, id: 'D', panels: [], active: null },
        },
      },
    ];
    act(() => port.push(HOST_A, { ...layout('/src/one', '5'), tabs }, '1' as DecimalU64));
    act(() => {
      view.result.current.move({ kind: 'tab', tile: 'S', panel: 'a' }, { tile: 'D', zone: 'center' });
    });
    await waitFor(() => expect(port.calls.filter((call) => call.kind === 'mutate')).toHaveLength(1));
    expect(port.calls.flatMap((call) => (call.kind === 'mutate' ? [call.ops] : []))).toEqual([
      [{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'D', index: 0 }],
    ]);
  });
});

describe('useSpaceLayout move', () => {
  const two = (revision = '1', tabs: string[] = ['a', 'b']): LayoutSnapshot => ({
    ...layout('/src/one', revision),
    tabs: oneTab({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 'S', panels: tabs, active: tabs[0] ?? null },
      b: { type: 'tile', id: 'T', panels: ['x'], active: 'x' },
    }),
  });
  const toT = [
    { kind: 'tab', tile: 'S', panel: 'b' },
    { tile: 'T', zone: 'center' },
  ] as const;
  const mutations = (port: MemoryLayoutPort) =>
    port.calls.flatMap((call) => (call.kind === 'mutate' ? [call.ops] : []));

  async function watching(snapshotToPush: LayoutSnapshot | null = two()) {
    const port = new MemoryLayoutPort();
    const view = mount(port, hosts(), key(HOST_A, '/src/one'));
    await settle();
    if (snapshotToPush !== null) act(() => port.push(HOST_A, snapshotToPush));
    return { port, view };
  }

  it('reports the shown tab once the daemon has applied the move', async () => {
    const { port, view } = await watching();
    const onApplied = vi.fn();
    act(() => expect(view.result.current.move(...toT, { onApplied })).toBe('move'));
    expect(mutations(port)).toEqual([[{ op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'T', index: 1 }]]);
    expect(onApplied).not.toHaveBeenCalled();
    await settle();
    act(() => port.push(HOST_A, two('2', ['a']), '2' as DecimalU64));
    expect(onApplied.mock.calls).toEqual([[{ tile: 'T', panel: 'b' }]]);
  });

  it('reports what the plan it sent shows, where a copy arrived before the move left', async () => {
    const pin = '.terminal/core-a/term-1';
    const tile = (id: string, panels: string[]) => ({ type: 'tile' as const, id, panels, active: panels[0] ?? null });
    const across = (revision: string, held: string[]): LayoutSnapshot => ({
      ...layout('/src/one', revision),
      tabs: [...oneTab(tile('S', [pin, 'p'])), { id: 'lt-1', name: null, root: tile('T', held) }],
    });
    const { port, view } = await watching(across('1', []));
    const onApplied = vi.fn();
    act(() => {
      view.result.current.addPanelTo('n', 'T');
      view.result.current.move({ kind: 'tile', tile: 'S', shown: pin }, { tile: 'T', zone: 'center' }, { onApplied });
    });
    await settle();
    // Another window pinned the same terminal there while the first change was out.
    act(() => port.push(HOST_A, across('2', ['n', pin]), '2' as DecimalU64));
    await settle();
    expect(mutations(port)).toHaveLength(2);
    act(() => port.push(HOST_A, across('3', ['n', pin, 'p']), '3' as DecimalU64));
    expect(onApplied.mock.calls).toEqual([[{ tile: 'T', panel: 'p' }]]);
  });

  it('plans against the newest layout received, not the one rendered', async () => {
    const { port, view } = await watching();
    act(() => {
      port.push(HOST_A, two('2', ['a']));
      expect(view.result.current.move(...toT)).toBe('stale');
    });
    expect(view.result.current.notice).toBe(STALE_NOTICE);
    expect(mutations(port)).toEqual([]);
  });

  it('gives a queued move up through onRefused when the layout turns read-only', async () => {
    const { port, view } = await watching(two('1', ['a', 'b', 'c']));
    const onRefused = vi.fn();
    act(() => {
      view.result.current.move({ kind: 'tab', tile: 'S', panel: 'a' }, { tile: 'T', zone: 'center' });
      view.result.current.move(...toT, { onRefused });
    });
    await settle();
    act(() => port.push(HOST_A, { ...two('2', ['b', 'c']), readOnly: true }, '2' as DecimalU64));
    expect(mutations(port)).toHaveLength(1);
    expect(onRefused).toHaveBeenCalledOnce();
    expect(view.result.current.notice).toBe(STALE_NOTICE);
  });

  it('says why a move too large to send is not sent', async () => {
    const many = Array.from({ length: 33 }, (_, i) => `p${String(i)}`);
    const { port, view } = await watching(two('1', many));
    act(() =>
      expect(
        view.result.current.move({ kind: 'tile', tile: 'S', shown: 'p0' }, { tile: 'T', zone: 'center' }),
      ).toBe('too-large'),
    );
    expect(view.result.current.notice).toBe(MOVE_TOO_LARGE_NOTICE);
    expect(mutations(port)).toEqual([]);
  });

  it('refuses a move with no layout to plan against', async () => {
    const { port, view } = await watching(null);
    const onRefused = vi.fn();
    act(() => expect(view.result.current.move(...toT, { onRefused })).toBe('none'));
    expect(onRefused).toHaveBeenCalledOnce();
    expect(mutations(port)).toEqual([]);
  });
});
