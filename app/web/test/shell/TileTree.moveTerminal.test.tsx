import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { BackendView } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import { ACTIVE_TERMINAL_TAB, type TerminalTabsContext } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { TileTree } from '../../src/shell/TileTree';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, firstTab, oneTab } from '../support/memoryLayoutPort';
import {
  HOST_ID,
  MemoryTerminalPort,
  type MemoryTerminalStream,
  attachedEvent,
  closedEvent,
  cursor,
  ownershipEvent,
  resizedEvent,
  startedEvent,
} from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
import { FakeResizeObserver, installTerminalDom } from '../support/terminalDom';

const INSTANCE = 'core-a';
const BACKEND: BackendView = { id: 'herdr-core', instance: INSTANCE };
const BUILD = terminal('term-1', 'build', 'make', 'running');
const PIN = `.terminal/${INSTANCE}/term-1`;
const PATH = '/work';
/** Longer than every delay a panel puts before a command, its fit resize's included. */
const SETTLED_MS = 1000;

const context: TerminalTabsContext = {
  hostId: HOST_ID,
  hostName: 'mini',
  backend: BACKEND,
  terminals: new Map([[BUILD.id, BUILD]]),
  spaceTerminals: [BUILD],
  activeTerminal: BUILD.id,
};

const tile = (id: string, panels: string[], active: string | null = panels[0] ?? null): LayoutNode => ({
  type: 'tile',
  id,
  panels,
  active,
});
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });

function layoutOf(root: LayoutNode, revision = '1'): LayoutSnapshot {
  return {
    space: PATH,
    layoutRevision: revision as DecimalU64,
    tabs: oneTab(root),
    readOnly: false,
    error: null,
    dropped: null,
  };
}

async function flush(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

/** Sizes the one terminal view and has the daemon attach and start the stream. */
async function goLive(stream: MemoryTerminalStream, attachment: number, owner: number | null) {
  const container = document.querySelector('.terminal-view');
  if (container === null) throw new Error('no terminal view');
  act(() => FakeResizeObserver.resize(container, 800, 340));
  await flush();
  act(() => {
    stream.emit(attachedEvent(1, attachment));
    stream.emit(startedEvent(cursor(attachment, 1, 0)));
    stream.emit(ownershipEvent(attachment, 1, owner));
  });
  await flush();
}

/** A tree showing `before`, with a way to show the layout a move leaves. */
async function mount(before: LayoutNode, focused: string) {
  const port = new MemoryTerminalPort();
  const fake = fakeXtermFactory();
  const tree = (root: LayoutNode, focusedTile: string) => (
    <TileTree
      layout={layoutOf(root)}
      tab={firstTab(layoutOf(root))}
      strip={null}
      notice={null}
      error={null}
      focusedTile={focusedTile}
      activeTabs={{}}
      onFocus={vi.fn()}
      onSelectTab={vi.fn()}
      onSplit={vi.fn()}
      onClose={vi.fn()}
      terminalPort={port}
      terminalTabs={context}
      createAdapter={fake.factory}
      space={{ hostId: HOST_ID, path: PATH }}
    />
  );
  const view = render(tree(before, focused));
  await flush();
  const moved = async (after: LayoutNode, focusedTile: string) => {
    view.rerender(tree(after, focusedTile));
    await flush();
  };
  return { port, fake, moved };
}

const bodyOf = (id: string) => document.querySelector(`[data-tile-id="${id}"] .tile-body`) as HTMLElement;
const attaches = (stream: MemoryTerminalStream | undefined) =>
  (stream?.commands('attach') ?? []).flatMap((command) =>
    command.op === 'attach' ? [[command.terminal, command.instance]] : [],
  );

/** Every attach and detach the port sees, in order, by stream. */
function recordAttachments(port: MemoryTerminalPort): string[] {
  const seen: string[] = [];
  port.onCommand = (stream, command) => {
    if (command.op === 'attach' || command.op === 'detach') {
      seen.push(`${command.op} ${String(port.streams.indexOf(stream))}`);
    }
  };
  return seen;
}

const BEFORE = split(tile('t1', [PIN, 'p1']), tile('t2', ['p2']));
const AFTER = split(tile('t1', ['p1']), split(tile('t2', ['p2']), tile('t3', [PIN])));

beforeEach(() => {
  installTerminalDom();
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('a terminal tab moved between tiles', () => {
  it('pinned terminal remounts and reattaches', async () => {
    const { port, fake, moved } = await mount(BEFORE, 't1');
    const seen = recordAttachments(port);
    const first = port.streams[0] as MemoryTerminalStream;
    await goLive(first, 7, 7);

    await moved(AFTER, 't3');
    const second = port.streams[1] as MemoryTerminalStream;
    await goLive(second, 9, null);

    expect(port.streams).toHaveLength(2);
    expect(seen).toEqual(['detach 0', 'attach 1']);
    expect(attaches(second)).toEqual([['term-1', INSTANCE]]);
    expect(bodyOf('t3').querySelector('[data-testid="terminal-panel"]')).not.toBeNull();
    expect(screen.getAllByTestId('terminal-panel')).toHaveLength(1);
    expect(fake.instances[0]?.disposed).toBe(true);
    expect(fake.instances[1]?.disposed).toBe(false);
    expect(second.commands('resize')).not.toHaveLength(0);
    expect(second.commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '9', ifVacant: '1' },
    ]);
  });

  it('late close of old attachment is ignored', async () => {
    const { port, fake, moved } = await mount(BEFORE, 't1');
    const first = port.streams[0] as MemoryTerminalStream;
    await goLive(first, 7, 7);
    await moved(AFTER, 't3');
    const second = port.streams[1] as MemoryTerminalStream;
    await goLive(second, 9, 9);
    const status = screen.queryByTestId('terminal-status')?.getAttribute('data-status');

    act(() => first.emit(closedEvent(cursor(7, 1, 1), 'detached')));
    await flush();

    expect(first.commands('close')).toHaveLength(1);
    expect(second.commands('detach')).toHaveLength(0);
    expect(second.commands('close')).toHaveLength(0);
    expect(fake.instances[1]?.disposed).toBe(false);
    expect(screen.queryByTestId('terminal-status')?.getAttribute('data-status')).toBe(status);
    expect(port.streams).toHaveLength(2);
  });

  it('follow-active tab moves', async () => {
    const before = split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', ['p2']));
    const { port, moved } = await mount(before, 't1');
    const first = port.streams[0] as MemoryTerminalStream;
    await goLive(first, 7, 7);

    await moved(tile('t2', ['p2', ACTIVE_TERMINAL_TAB], ACTIVE_TERMINAL_TAB), 't2');
    const second = port.streams[1] as MemoryTerminalStream;
    await goLive(second, 9, null);

    expect(first.commands('detach')).toEqual([{ op: 'detach', attachment: '7' }]);
    expect(attaches(second)).toEqual([['term-1', null]]);
    expect(bodyOf('t2').querySelector('[data-testid="terminal-panel"]')).not.toBeNull();
  });

  it('hidden terminal tab', async () => {
    const before = split(tile('t1', ['p1', PIN], 'p1'), tile('t2', ['p2']));
    const { port, moved } = await mount(before, 't1');
    const seen = recordAttachments(port);
    expect(port.streams).toHaveLength(0);

    await moved(split(tile('t1', ['p1']), tile('t2', ['p2', PIN], PIN)), 't2');
    await goLive(port.streams[0] as MemoryTerminalStream, 7, null);

    expect(port.streams).toHaveLength(1);
    expect(seen).toEqual(['attach 0']);
    expect(attaches(port.streams[0])).toEqual([['term-1', INSTANCE]]);
  });

  it.each<[string, LayoutNode]>([
    ['reordered in its own tile', split(tile('t1', ['p1', PIN], PIN), tile('t2', ['p2']))],
    ['left in place while its neighbour tab moves away', split(tile('t1', [PIN]), tile('t2', ['p2', 'p1']))],
  ])('a terminal %s keeps its attachment, and is not resized', async (_name, after) => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const { port, fake, moved } = await mount(BEFORE, 't1');
    const first = port.streams[0] as MemoryTerminalStream;
    await goLive(first, 7, 7);
    // The new owner fits the 80 by 24 PTY to its panel once, a moment after it goes live. That
    // resize is due whether or not a tab moves, so it is done before the move.
    act(() => vi.advanceTimersByTime(SETTLED_MS));
    expect(first.commands('resize')).toEqual([
      { op: 'resize', attachment: '7', ownershipGeneration: '1', size: { cols: 100, rows: 20 } },
    ]);
    act(() => first.emit(resizedEvent(cursor(7, 1, 1), 100, 20)));
    await flush();
    const sent = first.sent.length;

    await moved(after, 't1');
    act(() => vi.advanceTimersByTime(SETTLED_MS));

    expect(port.streams).toHaveLength(1);
    expect(fake.instances).toHaveLength(1);
    expect(fake.instances[0]?.disposed).toBe(false);
    expect(first.sent.slice(sent).filter(({ op }) => op === 'detach' || op === 'attach' || op === 'resize')).toEqual([]);
  });

  it('no focus moves', async () => {
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function geometry(this: Element) {
      const found = this.closest('.tile');
      const index = found === null ? 0 : [...document.querySelectorAll('.tile')].indexOf(found);
      const [top, height] = this.matches('.tile-bar') ? [0, 40] : [40, 300];
      const width = found === null ? 0 : 400;
      return { left: index * 400, top, width, height } as DOMRect;
    });
    const hosts = snapshot([
      host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH, [BUILD])], BACKEND),
    ]);
    const state: ClientState = {
      ...defaultClientState(),
      lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
      spaces: {
        [PATH]: { spaceId: PATH, focusedTile: 't1', activeTerminal: 'term-1' as TermId, activeTabs: {} },
      },
    };
    const layoutPort = new MemoryLayoutPort();
    const terminalPort = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    render(
      <App
        port={new MemoryHostsPort(hosts)}
        clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
        layoutPort={layoutPort}
        terminalPort={terminalPort}
        createAdapter={fake.factory}
        newTileId={() => 't3'}
      />,
    );
    await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
    act(() => layoutPort.push(HOST_A, layoutOf(BEFORE)));
    await flush();
    await goLive(terminalPort.streams[0] as MemoryTerminalStream, 7, 7);

    const tab = document.querySelector(`[role="tab"][data-panel-id="${PIN}"]`) as HTMLElement;
    fireEvent.pointerDown(tab, { pointerId: 1, button: 0, buttons: 1, clientX: 40, clientY: 20 });
    fireEvent.pointerMove(tab, { pointerId: 1, buttons: 1, clientX: 780, clientY: 190 });
    fireEvent.pointerUp(tab, { pointerId: 1, button: 0, buttons: 0, clientX: 780, clientY: 190 });
    act(() => layoutPort.push(HOST_A, layoutOf(AFTER, '2'), '2' as DecimalU64));
    await flush();
    await goLive(terminalPort.streams[1] as MemoryTerminalStream, 9, null);

    expect(document.querySelector('.tile[aria-current="true"]')?.getAttribute('data-tile-id')).toBe('t3');
    expect(bodyOf('t3').querySelector('[data-testid="terminal-panel"]')).not.toBeNull();
    expect(fake.instances.map((instance) => instance.focused)).toEqual([false, false]);
    expect(document.activeElement?.closest('.terminal-panel') ?? null).toBeNull();
  });
});
