import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { BackendView } from '../../src/model/hosts';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import type { DecimalU64, TermId } from '../../src/model/ids';
import { ACTIVE_TERMINAL_TAB, type TerminalTabsContext } from '../../src/model/terminalTabs';
import { FocusRequest } from '../../src/panels/focusRequest';
import { type TerminalFocus, TileTree } from '../../src/shell/TileTree';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import {
  HOST_ID,
  MemoryTerminalPort,
  attachedEvent,
  closedEvent,
  cursor,
  ownershipEvent,
  startedEvent,
} from '../support/memoryTerminalPort';
import { terminal } from '../support/snapshots';
import { FakeResizeObserver, installTerminalDom } from '../support/terminalDom';
import { firstTab, oneTab } from '../support/memoryLayoutPort';

const INSTANCE = 'core-a';
const BACKEND: BackendView = { id: 'herdr-core', instance: INSTANCE };
const BUILD = terminal('term-1', 'build', 'make', 'running');
const DEPLOY = terminal('term-2', 'deploy', 'ship', 'idle');
const DONE = terminal('term-3', 'done', 'true', 'exited');
const PIN_1 = `.terminal/${INSTANCE}/term-1`;
const PIN_2 = `.terminal/${INSTANCE}/term-2`;
const PIN_3 = `.terminal/${INSTANCE}/term-3`;

function context(over: Partial<TerminalTabsContext> = {}): TerminalTabsContext {
  const terminals = [BUILD, DEPLOY, DONE];
  return {
    hostId: HOST_ID,
    hostName: 'mini',
    backend: BACKEND,
    terminals: new Map(terminals.map((t) => [t.id, t])),
    spaceTerminals: terminals,
    activeTerminal: BUILD.id,
    ...over,
  };
}

function tile(id: string, panels: string[], active: string | null = panels[0] ?? null): LayoutNode {
  return { type: 'tile', id, panels, active };
}

function layout(a: LayoutNode, b: LayoutNode | null = null): LayoutSnapshot {
  return {
    space: '/work',
    layoutRevision: '1' as LayoutSnapshot['layoutRevision'],
    tabs: oneTab(b === null ? a : { type: 'split', dir: 'h', ratio: 0.5, a, b }),
    readOnly: false,
    error: null,
    dropped: null,
  };
}

interface Options {
  focused?: string;
  ctx?: TerminalTabsContext | null;
  offline?: 'disconnected' | null;
  panels?: boolean;
}

interface Handlers {
  onCloseTab?: (tile: string, panel: string) => void;
  onSelectActiveTerminal?: (terminal: string) => void;
  onRepinTerminal?: (previous: string, terminal: string, tile: string) => void;
  onPickTerminal?: (tile: string, terminal: TermId, repin: boolean) => void;
  focusTarget?: TerminalFocus | null;
}

function tree(
  port: MemoryTerminalPort,
  fake: ReturnType<typeof fakeXtermFactory>,
  snapshot: LayoutSnapshot,
  handlers: Handlers = {},
  { focused = 't1', ctx = context(), offline = null, panels = false }: Options = {},
) {
  return (
    <TileTree
      layout={snapshot}
      tab={firstTab(snapshot)}
      strip={null}
      notice={null}
      error={null}
      focusedTile={focused}
      activeTabs={{}}
      onFocus={vi.fn()}
      onSelectTab={vi.fn()}
      onSplit={vi.fn()}
      onClose={vi.fn()}
      terminalPort={port}
      terminalTabs={ctx}
      offline={offline}
      createAdapter={fake.factory}
      space={{ hostId: HOST_ID, path: '/work' }}
      {...(panels
        ? {
            panelPort: new MemoryPanelPort(),
            panels: {
              session: 1,
              connected: true,
              authoritative: true,
              list: {
                space: '/work',
                panels: [
                  {
                    id: PIN_1,
                    title: 'A listed lookalike',
                    renderer: 'markdown',
                    revision: '1' as DecimalU64,
                    state: 'validated',
                    error: null,
                    createdBy: null,
                    lifetime: 'persistent',
                  },
                ],
                closedPanels: [],
                skipped: [],
                error: null,
              },
            },
          }
        : {})}
      {...handlers}
    />
  );
}

async function flush(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

const tabButton = (id: string) => document.querySelector(`[role="tab"][data-panel-id="${id}"]`) as HTMLElement;
const closeButton = (label: string) => screen.getByRole('button', { name: `Close panel ${label}` });
const bodyOf = (id: string) => document.querySelector(`[data-tile-id="${id}"] .tile-body`) as HTMLElement;

beforeEach(() => {
  installTerminalDom();
});

describe('TileTree terminal tabs', () => {
  it('terminal_panels_show_in_unfocused_tiles', async () => {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    render(tree(port, fake, layout(tile('t1', ['p1']), tile('t2', [ACTIVE_TERMINAL_TAB])), {}, { focused: 't1' }));
    await flush();
    const panel = document.querySelector('[data-tile-id="t2"] [data-testid="terminal-panel"]');
    expect(panel).not.toBeNull();
    expect(screen.getAllByTestId('terminal-panel')).toHaveLength(1);
    expect(bodyOf('t2').textContent).toContain('build');
    expect(port.streams).toHaveLength(1);
  });

  it('two_pinned_terminal_tabs_show_side_by_side', async () => {
    const port = new MemoryTerminalPort();
    render(tree(port, fakeXtermFactory(), layout(tile('t1', [PIN_1]), tile('t2', [PIN_2]))));
    await flush();
    expect(screen.getAllByTestId('terminal-panel')).toHaveLength(2);
    expect(bodyOf('t1').textContent).toContain('build');
    expect(bodyOf('t2').textContent).toContain('deploy');
    expect(port.streams).toHaveLength(2);
  });

  it('only the shown tab of a tile is mounted', async () => {
    const port = new MemoryTerminalPort();
    render(tree(port, fakeXtermFactory(), layout(tile('t1', [PIN_1, PIN_2], PIN_1))));
    await flush();
    expect(screen.getAllByTestId('terminal-panel')).toHaveLength(1);
    expect(port.streams).toHaveLength(1);
  });

  it('labels the tabs and marks their entry kinds', async () => {
    const ctx = context({ activeTerminal: DEPLOY.id });
    render(
      tree(
        new MemoryTerminalPort(),
        fakeXtermFactory(),
        layout(tile('t1', [ACTIVE_TERMINAL_TAB, PIN_1, '.terminal/core-a/gone-1', '.terminal/zzz', '.bogus'], '.bogus')),
        {},
        { ctx },
      ),
    );
    await flush();
    const seen = [ACTIVE_TERMINAL_TAB, PIN_1, '.terminal/core-a/gone-1', '.terminal/zzz', '.bogus'].map((id) => [
      tabButton(id).textContent,
      tabButton(id).getAttribute('data-panel-entry'),
    ]);
    expect(seen).toEqual([
      ['Active: deploy', 'active-terminal'],
      ['build', 'terminal'],
      ['gone-1', 'terminal-gone'],
      ['.terminal/zzz', 'missing'],
      ['.bogus', 'missing'],
    ]);
  });

  const removeTitles = (panels: string[], ctx: TerminalTabsContext = context()): string[] => {
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', panels)), { onCloseTab: vi.fn() }, { ctx }));
    return screen.getAllByRole('button', { name: /^Close panel / }).map((button) => button.title);
  };

  it('a terminal tab × says that the terminal keeps running when it is running', () => {
    expect(removeTitles([PIN_1, PIN_2, ACTIVE_TERMINAL_TAB])).toEqual(
      Array(3).fill('Remove tab (the terminal keeps running)'),
    );
  });

  it('a terminal tab × claims nothing about a terminal that exited, is gone or is not resolved', () => {
    const unsure = terminal('term-4', 'lost', 'true', 'unknown');
    const ctx = context({ terminals: new Map([DONE, unsure].map((t) => [t.id, t])), activeTerminal: null });
    const gone = `.terminal/${INSTANCE}/term-9`;
    const tabs = [PIN_3, `.terminal/${INSTANCE}/term-4`, gone, ACTIVE_TERMINAL_TAB, '.nonsense'];
    expect(removeTitles(tabs, ctx)).toEqual(Array(5).fill('Remove tab'));
  });

  it('the follow-active × claims nothing once its terminal has exited', () => {
    expect(removeTitles([ACTIVE_TERMINAL_TAB], context({ activeTerminal: DONE.id }))).toEqual(['Remove tab']);
  });

  it('the follow-active tab with no active terminal says to pick one and attaches nothing', async () => {
    const port = new MemoryTerminalPort();
    render(tree(port, fakeXtermFactory(), layout(tile('t1', [ACTIVE_TERMINAL_TAB])), {}, { ctx: context({ activeTerminal: null }) }));
    await flush();
    expect(tabButton(ACTIVE_TERMINAL_TAB).textContent).toBe('Active terminal');
    expect(bodyOf('t1').textContent).toBe('No active terminal. Pick one in the rail.');
    expect(port.streams).toHaveLength(0);
  });

  it('a_missing_view_tab_shows_missing_not_the_terminal', async () => {
    const port = new MemoryTerminalPort();
    render(
      tree(port, fakeXtermFactory(), layout(tile('t1', ['ghost'])), {}, { focused: 't1', panels: true }),
    );
    await flush();
    expect(screen.queryByTestId('terminal-panel')).toBeNull();
    expect(bodyOf('t1').textContent).toContain('Panel ghost is missing');
    expect(bodyOf('t1').querySelector('code')?.textContent).toBe('ghost');
    expect(port.streams).toHaveLength(0);
  });

  it('an unknown tab with no terminal context shows missing with its ID as code', async () => {
    render(
      tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', ['.bogus'])), {}, { ctx: null, panels: true }),
    );
    await flush();
    expect(bodyOf('t1').textContent).toBe('Panel .bogus is missing');
    expect(bodyOf('t1').querySelector('code')?.textContent).toBe('.bogus');
  });

  it('an unknown terminal tab shows missing, and a listed panel cannot take a reserved ID', async () => {
    const port = new MemoryTerminalPort();
    const view = render(
      tree(port, fakeXtermFactory(), layout(tile('t1', ['.bogus'])), {}, { panels: true }),
    );
    await flush();
    expect(bodyOf('t1').textContent).toBe('Panel .bogus is missing');
    expect(bodyOf('t1').querySelector('code')?.textContent).toBe('.bogus');
    expect(tabButton('.bogus').getAttribute('data-panel-entry')).toBe('missing');
    view.rerender(tree(port, fakeXtermFactory(), layout(tile('t1', [PIN_1])), {}, { panels: true }));
    await flush();
    expect(tabButton(PIN_1).getAttribute('data-panel-entry')).toBe('terminal');
    expect(tabButton(PIN_1).textContent).toBe('build');
    expect(screen.getByTestId('terminal-panel')).not.toBeNull();
    expect(document.querySelector('.view-panel')).toBeNull();
  });

  it('a pinned tab before the first terminal list is pending: no attach, × disabled and titled Loading', async () => {
    const port = new MemoryTerminalPort();
    render(
      tree(port, fakeXtermFactory(), layout(tile('t1', [PIN_1])), { onCloseTab: vi.fn() }, { ctx: context({ backend: null }) }),
    );
    await flush();
    expect(bodyOf('t1').textContent).toBe("Waiting for the host's terminal list…");
    expect(tabButton(PIN_1).getAttribute('data-panel-entry')).toBe('terminal-pending');
    const close = closeButton('term-1') as HTMLButtonElement;
    expect(close.disabled).toBe(true);
    expect(close.title).toBe('Loading…');
    expect(screen.queryByRole('button', { name: 'Close' })).toBeNull();
    expect(port.streams).toHaveLength(0);
  });

  it('a_gone_pinned_tab_offers_close_only', async () => {
    const port = new MemoryTerminalPort();
    const onCloseTab = vi.fn();
    const texts: string[] = [];
    const cases: [TerminalTabsContext, string, string, string][] = [
      [context(), '.terminal/core-a/term-9', 'Terminal term-9 is gone. The host no longer lists it.', 'term-9'],
      [
        context({ backend: { id: 'herdr-core', instance: 'core-b' } }),
        PIN_1,
        'Terminal term-1 is gone. It belonged to a terminal backend this host no longer runs.',
        'term-1',
      ],
      [
        context({ backend: { id: 'herdr-core', instance: null } }),
        PIN_1,
        "Terminal term-1 can't be shown: the host doesn't say which terminal backend instance it runs.",
        'term-1',
      ],
    ];
    for (const [ctx, tab, text, termId] of cases) {
      const view = render(tree(port, fakeXtermFactory(), layout(tile('t1', [tab])), { onCloseTab }, { ctx }));
      await flush();
      texts.push(screen.getByTestId('gone-terminal-message').textContent ?? '');
      expect(text).toBe(texts.at(-1));
      expect(screen.getByTestId('gone-terminal-message').querySelector('code')?.textContent).toBe(termId);
      expect(screen.queryByTestId('terminal-panel')).toBeNull();
      expect(screen.queryByTestId('terminal-switcher')).toBeNull();
      fireEvent.click(within(document.querySelector('[data-testid="gone-terminal"]') as HTMLElement).getByRole('button', { name: 'Close' }));
      view.unmount();
    }
    expect(onCloseTab.mock.calls.map((call) => call[1])).toEqual(['.terminal/core-a/term-9', PIN_1, PIN_1]);
    expect(port.streams).toHaveLength(0);
  });

  it('an_exited_pinned_tab_keeps_its_screen_and_offers_close', async () => {
    const port = new MemoryTerminalPort();
    const onCloseTab = vi.fn();
    render(tree(port, fakeXtermFactory(), layout(tile('t1', [PIN_3])), { onCloseTab }));
    await flush();
    expect(screen.getByTestId('terminal-panel')).not.toBeNull();
    const close = within(screen.getByTestId('terminal-panel')).getByRole('button', { name: 'Close' });
    fireEvent.click(close);
    expect(onCloseTab).toHaveBeenCalledWith('t1', PIN_3);
  });

  it('the follow-active tab offers no Close in its panel', async () => {
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [ACTIVE_TERMINAL_TAB])), { onCloseTab: vi.fn() }, { ctx: context({ activeTerminal: DONE.id }) }));
    await flush();
    expect(within(screen.getByTestId('terminal-panel')).queryByRole('button', { name: 'Close' })).toBeNull();
  });

  it('terminal_tab_controls_are_disabled_while_offline', async () => {
    const port = new MemoryTerminalPort();
    render(
      tree(port, fakeXtermFactory(), layout(tile('t1', [PIN_3, '.terminal/core-a/term-9'], PIN_3), tile('t2', ['.terminal/core-a/term-9'])), { onCloseTab: vi.fn() }, { offline: 'disconnected' }),
    );
    await flush();
    for (const button of screen.getAllByRole('button', { name: /^Close panel / })) {
      expect((button as HTMLButtonElement).disabled).toBe(true);
      expect(button.title).toBe('Host disconnected');
    }
    const panel = screen.getByTestId('terminal-panel');
    const close = within(panel).getByRole('button', { name: 'Close' }) as HTMLButtonElement;
    expect(close.disabled).toBe(true);
    expect(close.title).toBe('Host disconnected');
    const gone = within(bodyOf('t2')).getByRole('button', { name: 'Close' }) as HTMLButtonElement;
    expect(gone.disabled).toBe(true);
    for (const option of within(panel).getAllByRole('option')) {
      expect((option as HTMLOptionElement).disabled).toBe(true);
    }
  });

  it('the follow-active dropdown lists the space terminals and picks without a layout change', async () => {
    const onSelectActiveTerminal = vi.fn();
    render(
      tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [ACTIVE_TERMINAL_TAB])), { onSelectActiveTerminal }, { offline: 'disconnected' }),
    );
    await flush();
    const select = screen.getByTestId('terminal-switcher') as HTMLSelectElement;
    expect([...select.options].map((o) => [o.textContent, o.disabled])).toEqual([
      ['build (running)', false],
      ['deploy (idle)', false],
      ['done (exited)', false],
    ]);
    fireEvent.change(select, { target: { value: 'term-2' } });
    expect(onSelectActiveTerminal).toHaveBeenCalledWith('term-2');
  });

  it('the pinned dropdown re-pins, and disables a terminal already open elsewhere', async () => {
    const onRepinTerminal = vi.fn();
    render(
      tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [PIN_1]), tile('t2', [PIN_2])), { onRepinTerminal }),
    );
    await flush();
    const select = within(bodyOf('t1')).getByTestId('terminal-switcher') as HTMLSelectElement;
    expect([...select.options].map((o) => [o.textContent, o.disabled])).toEqual([
      ['build (running)', false],
      ['deploy (already open)', true],
      ['done (exited)', false],
    ]);
    fireEvent.change(select, { target: { value: 'term-3' } });
    expect(onRepinTerminal).toHaveBeenCalledWith(PIN_1, PIN_3, 't1');
  });

  it('the pinned dropdown shows a pin of another space as its current option', async () => {
    const onRepinTerminal = vi.fn();
    const ctx = context({ spaceTerminals: [DEPLOY, DONE] });
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [PIN_1])), { onRepinTerminal }, { ctx }));
    await flush();
    const select = within(bodyOf('t1')).getByTestId('terminal-switcher') as HTMLSelectElement;
    expect(select.value).toBe('term-1');
    expect([...select.options].map((o) => [o.value, o.textContent, o.disabled])).toEqual([
      ['term-1', 'build (running)', false],
      ['term-2', 'deploy (idle)', false],
      ['term-3', 'done (exited)', false],
    ]);
    expect(select.selectedOptions[0]?.value).toBe('term-1');
    fireEvent.change(select, { target: { value: 'term-2' } });
    expect(onRepinTerminal).toHaveBeenCalledWith(PIN_1, PIN_2, 't1');
  });

  it('the follow-active dropdown shows an active terminal of another space as its current option', async () => {
    const ctx = context({ spaceTerminals: [DEPLOY] });
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [ACTIVE_TERMINAL_TAB])), {}, { ctx }));
    await flush();
    const select = screen.getByTestId('terminal-switcher') as HTMLSelectElement;
    expect(select.value).toBe('term-1');
    expect([...select.options].map((o) => o.value)).toEqual(['term-1', 'term-2']);
  });

  it('a terminal whose ID is too long to pin is disabled with its own reason, not as already open', async () => {
    const long = terminal('x'.repeat(300), 'long', 'sh', 'idle');
    const ctx = context({ spaceTerminals: [BUILD, long] });
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [PIN_1])), {}, { ctx }));
    await flush();
    const select = within(bodyOf('t1')).getByTestId('terminal-switcher') as HTMLSelectElement;
    const option = [...select.options].find((o) => o.value === long.id) as HTMLOptionElement;
    expect(option.textContent).toBe("long (can't be pinned)");
    expect(option.disabled).toBe(true);
    expect(option.title).toBe("This terminal can't be pinned: its ID is invalid or too long");
    expect(option.title).not.toContain('Already open');
  });

  it('each disabled option names its own reason', async () => {
    const long = terminal('x'.repeat(300), 'long', 'sh', 'idle');
    const ctx = context({ spaceTerminals: [BUILD, DEPLOY, long] });
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [PIN_1]), tile('t2', [PIN_2])), {}, { ctx }));
    await flush();
    const select = within(bodyOf('t1')).getByTestId('terminal-switcher') as HTMLSelectElement;
    expect([...select.options].map((o) => [o.value, o.disabled, o.title])).toEqual([
      ['term-1', false, ''],
      ['term-2', true, 'Already open in this layout'],
      [long.id, true, "This terminal can't be pinned: its ID is invalid or too long"],
    ]);
  });

  it('shows the backend id in the header', async () => {
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [PIN_1]))));
    await flush();
    expect(screen.getByTestId('terminal-backend').textContent).toBe('herdr-core');
  });

  it('only the focused tile claims an unowned terminal, and the claim follows the focus', async () => {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    const both = layout(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [PIN_1]));
    const view = render(tree(port, fake, both, {}, { focused: 't1' }));
    await flush();
    const [one, two] = port.streams;
    if (one === undefined || two === undefined) throw new Error('two streams expected');
    const containers = document.querySelectorAll('.terminal-view');
    expect(containers).toHaveLength(2);
    for (const container of containers) act(() => FakeResizeObserver.resize(container, 800, 340));
    await flush();
    act(() => {
      for (const [stream, attachment] of [[one, 7], [two, 8]] as const) {
        stream.emit(attachedEvent(1, attachment));
        stream.emit(startedEvent(cursor(attachment, 1, 0)));
        stream.emit(ownershipEvent(attachment, 1, null));
      }
    });
    await flush();
    expect(one.commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: '1' },
    ]);
    expect(two.commands('requestOwnership')).toEqual([]);
    const ops = one.sent.map((command) => command.op);
    expect(ops.indexOf('resize')).toBeGreaterThanOrEqual(0);
    expect(ops.lastIndexOf('resize')).toBeLessThan(ops.indexOf('requestOwnership'));

    view.rerender(tree(port, fake, both, {}, { focused: 't2' }));
    await flush();
    expect(two.commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '8', ifVacant: '1' },
    ]);
    expect(one.commands('requestOwnership')).toHaveLength(1);
  });

  it('unmounting a panel stops its controller: detach is sent and its stream closed', async () => {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    const view = render(tree(port, fake, layout(tile('t1', [ACTIVE_TERMINAL_TAB]))));
    await flush();
    const container = document.querySelector('.terminal-view');
    if (container === null) throw new Error('no terminal view');
    act(() => FakeResizeObserver.resize(container, 800, 340));
    await flush();
    const stream = port.streams[0];
    if (stream === undefined) throw new Error('stream not open');
    act(() => {
      stream.emit(attachedEvent(1, 7));
      stream.emit(startedEvent(cursor(7, 1, 0)));
      stream.emit(ownershipEvent(7, 1, 8));
    });
    await flush();
    expect(stream.commands('detach')).toHaveLength(0);
    view.rerender(tree(port, fake, layout(tile('t1', [ACTIVE_TERMINAL_TAB])), {}, { ctx: context({ activeTerminal: null }) }));
    await flush();
    act(() => stream.emit(closedEvent(cursor(7, 1, 1), 'detached')));
    await flush();
    expect(screen.queryByTestId('terminal-panel')).toBeNull();
    expect(stream.commands('detach')).toEqual([{ op: 'detach', attachment: '7' }]);
    expect(stream.commands('close')).toHaveLength(1);
    expect(fake.instances[0]?.disposed).toBe(true);
  });

  it('switching the active terminal remounts the panel: term-1 is detached and term-2 attached', async () => {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    const one = layout(tile('t1', [ACTIVE_TERMINAL_TAB]));
    const view = render(tree(port, fake, one));
    await flush();
    const resize = () => {
      const container = document.querySelector('.terminal-view');
      if (container === null) throw new Error('no terminal view');
      act(() => FakeResizeObserver.resize(container, 800, 340));
    };
    resize();
    await flush();
    const first = port.streams[0];
    if (first === undefined) throw new Error('stream not open');
    act(() => {
      first.emit(attachedEvent(1, 7));
      first.emit(startedEvent(cursor(7, 1, 0)));
      first.emit(ownershipEvent(7, 1, 8));
    });
    await flush();
    view.rerender(tree(port, fake, one, {}, { ctx: context({ activeTerminal: DEPLOY.id }) }));
    await flush();
    act(() => first.emit(closedEvent(cursor(7, 1, 1), 'detached')));
    await flush();
    resize();
    await flush();
    expect(first.commands('detach')).toEqual([{ op: 'detach', attachment: '7' }]);
    expect(port.streams).toHaveLength(2);
    expect(
      port.streams[1]?.commands('attach').flatMap((command) => (command.op === 'attach' ? [command.terminal] : [])),
    ).toEqual(['term-2' as TermId]);
    expect(screen.getAllByTestId('terminal-panel')).toHaveLength(1);
  });
});

describe('TileTree terminal focus (#295)', () => {
  const term = (id: string) => id as TermId;

  /** Each stream's attach answers and its `started` creates an instance. */
  async function goLive(port: MemoryTerminalPort): Promise<void> {
    act(() => {
      port.streams.forEach((stream, index) => {
        stream.emit(attachedEvent(1, 7 + index));
        stream.emit(startedEvent(cursor(7 + index, 1, 0)));
      });
    });
    await flush();
  }

  const focusedIn = (fake: ReturnType<typeof fakeXtermFactory>, tile: string): boolean[] =>
    fake.instances.filter((instance) => bodyOf(tile).contains(instance.host)).map((instance) => instance.focused);

  it('the follow-active dropdown reports the pick for its tile before it switches', async () => {
    const calls: string[] = [];
    const handlers: Handlers = {
      onPickTerminal: (tile, terminal, repin) => calls.push(`pick ${tile} ${terminal}${repin ? ' repin' : ''}`),
      onSelectActiveTerminal: (terminal) => calls.push(`select ${terminal}`),
    };
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', ['p1']), tile('t2', [ACTIVE_TERMINAL_TAB])), handlers));
    await flush();
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    expect(calls).toEqual(['pick t2 term-2', 'select term-2']);
  });

  it('the pinned dropdown reports the pick before it re-pins, and only a pick it can pin', async () => {
    const calls: string[] = [];
    const handlers: Handlers = {
      onPickTerminal: (tile, terminal, repin) => calls.push(`pick ${tile} ${terminal}${repin ? ' repin' : ''}`),
      onRepinTerminal: (previous, next, tile) => calls.push(`repin ${previous} ${next} ${tile}`),
    };
    const long = terminal('x'.repeat(300), 'long', 'sh', 'idle');
    const ctx = context({ spaceTerminals: [BUILD, DONE, long] });
    render(tree(new MemoryTerminalPort(), fakeXtermFactory(), layout(tile('t1', [PIN_1])), handlers, { ctx }));
    await flush();
    const select = screen.getByTestId('terminal-switcher');
    fireEvent.change(select, { target: { value: 'term-3' } });
    expect(calls).toEqual([`pick t1 term-3 repin`, `repin ${PIN_1} ${PIN_3} t1`]);
    calls.length = 0;
    // A disabled option can't be picked; a change naming it anyway re-pins nothing and asks for no focus.
    fireEvent.change(select, { target: { value: long.id } });
    expect(calls).toEqual([]);
  });

  it('a focus target reaches only the panel of its tile showing its terminal', async () => {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    const request = new FocusRequest();
    const focusTarget: TerminalFocus = { tile: 't2', terminal: term('term-2'), request };
    render(tree(port, fake, layout(tile('t1', [PIN_1]), tile('t2', [PIN_2])), { focusTarget }));
    await flush();
    await goLive(port);
    expect(focusedIn(fake, 't1')).toEqual([false]);
    expect(focusedIn(fake, 't2')).toEqual([true]);
    expect(request.pending).toBe(false);
  });

  it('a tile still showing another terminal never takes it, and takes it once it shows that terminal', async () => {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    const request = new FocusRequest();
    const focusTarget: TerminalFocus = { tile: 't1', terminal: term('term-2'), request };
    const view = render(tree(port, fake, layout(tile('t1', [PIN_1])), { focusTarget }));
    await flush();
    await goLive(port);
    expect(focusedIn(fake, 't1')).toEqual([false]);
    expect(request.pending).toBe(true);
    // The layout now holds the re-pin.
    view.rerender(tree(port, fake, layout(tile('t1', [PIN_2])), { focusTarget }));
    await flush();
    const stream = port.streams[1];
    if (stream === undefined) throw new Error('stream not open');
    act(() => {
      stream.emit(attachedEvent(1, 9));
      stream.emit(startedEvent(cursor(9, 1, 0)));
    });
    await flush();
    expect(fake.instances.map((instance) => instance.focused)).toEqual([false, true]);
    expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '9' }]);
  });

  it('a panel that stops showing the terminal before it is live drops the request', async () => {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    const request = new FocusRequest();
    const focusTarget: TerminalFocus = { tile: 't1', terminal: term('term-1'), request };
    const view = render(tree(port, fake, layout(tile('t1', [PIN_1, 'p1'], PIN_1)), { focusTarget }));
    await flush();
    view.rerender(tree(port, fake, layout(tile('t1', [PIN_1, 'p1'], 'p1')), { focusTarget }));
    await flush();
    expect(request.pending).toBe(false);
  });
});
