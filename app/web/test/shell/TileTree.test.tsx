import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { dictWith, emptyDict } from '../../src/model/dict';
import { type LayoutNode, type LayoutSnapshot, parseLayoutEvent } from '../../src/model/layout';
import type { DecimalU64 } from '../../src/model/ids';
import type { PanelSummary } from '../../src/model/panels';
import { OFFLINE_NOTICE, OFFLINE_TITLE, type OfflineReason } from '../../src/shell/offlineLayout';
import { TileTree } from '../../src/shell/TileTree';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { stripComments } from '../support/css';
import { firstTab, loadLayoutEventFixture, oneTab } from '../support/memoryLayoutPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';

function fixtureLayout(overrides: Partial<LayoutSnapshot> = {}): LayoutSnapshot {
  const event = parseLayoutEvent(loadLayoutEventFixture().snapshot);
  if (event.kind !== 'snapshot') throw new Error('fixture is a snapshot');
  return { ...event.snapshot, ...overrides };
}

function mount(layout: LayoutSnapshot, notice: string | null = null) {
  const handlers = {
    onFocus: vi.fn(),
    onSelectTab: vi.fn(),
    onSplit: vi.fn(),
    onClose: vi.fn(),
    terminalPort: new MemoryTerminalPort(),
  };
  render(
    <TileTree
      layout={layout}
      tab={firstTab(layout)}
      strip={null}
      notice={notice}
      error={null}
      focusedTile="t1"
      activeTabs={{ t1: 'p1' }}
      {...handlers}
    />,
  );
  return handlers;
}

const tile = (id: string) => within(document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement);

describe('TileTree', () => {
  it('renders the split tree with ratios and the focused tile', () => {
    mount(fixtureLayout({ error: null, dropped: null }));
    const split = document.querySelector('.split') as HTMLElement;
    expect(split.getAttribute('data-dir')).toBe('h');
    const panes = split.querySelectorAll(':scope > .split-pane');
    expect((panes[0] as HTMLElement).style.flex).toBe('0.25 1 0px');
    expect((panes[1] as HTMLElement).style.flex).toBe('0.75 1 0px');
    expect(document.querySelector('[data-tile-id="t1"]')?.getAttribute('aria-current')).toBe('true');
    expect(tile('t1').getByRole('tab', { name: 'p1' }).getAttribute('aria-selected')).toBe('true');
    expect(tile('t1').getByRole('tab', { name: 'p2' }).getAttribute('aria-selected')).toBe('false');
    expect(tile('t2').getByRole('tabpanel').textContent).toBe('No panels');
  });

  it('shows the bare tab ID as code when there is no panel port', () => {
    const root: LayoutNode = { type: 'tile', id: 't1', panels: ['a'], active: 'a' };
    render(
      <TileTree
        layout={fixtureLayout({ tabs: oneTab(root), error: null, dropped: null })}
        tab={firstTab(fixtureLayout({ tabs: oneTab(root), error: null, dropped: null }))}
        strip={null}
        notice={null}
        error={null}
        focusedTile="t1"
        activeTabs={{ t1: 'a' }}
        onFocus={vi.fn()}
        onSelectTab={vi.fn()}
        onSplit={vi.fn()}
        onClose={vi.fn()}
        terminalPort={new MemoryTerminalPort()}
      />,
    );
    const body = tile('t1').getByRole('tabpanel');
    expect(body.textContent).toBe('a');
    expect(body.querySelector('code')?.textContent).toBe('a');
  });

  it('draws the tracker before there is anything to know of the terminals', () => {
    const root: LayoutNode = { type: 'tile', id: 't1', panels: ['.tracker', '.other'], active: '.tracker' };
    const layout = fixtureLayout({ tabs: oneTab(root), error: null, dropped: null });
    const tree = (tracker?: string) => (
      <TileTree
        layout={layout} tab={firstTab(layout)} strip={null} notice={null} error={null} focusedTile="t1" activeTabs={{}} tracker={tracker}
        onFocus={vi.fn()} onSelectTab={vi.fn()} onSplit={vi.fn()} onClose={vi.fn()} terminalPort={new MemoryTerminalPort()}
      />
    );
    const { rerender } = render(tree('The list'));
    expect(tile('t1').getByRole('tabpanel').textContent).toBe('The list');
    expect(tile('t1').getAllByRole('tab').map((tab) => tab.textContent)).toEqual(['Tracker', '.other']);
    rerender(tree());
    expect(tile('t1').getByRole('tabpanel').textContent).toBe('Panel .tracker is missing');
  });

  it('shows invalid-file error banner', () => {
    mount(fixtureLayout({ dropped: null }));
    expect(screen.getByRole('alert').textContent).toBe('layout.json is invalid');
    expect(document.querySelector('[data-tile-id="t1"]')).not.toBeNull();
  });

  it('shows dropped notice', () => {
    mount(fixtureLayout({ error: null }), "Layout changed elsewhere; your change wasn't applied.");
    const notices = screen.getAllByRole('status').map((node) => node.textContent);
    expect(notices).toEqual(['dropped', "Layout changed elsewhere; your change wasn't applied."]);
  });

  it('split and close send ops', () => {
    const { onSplit, onClose, onFocus, onSelectTab } = mount(fixtureLayout({ error: null, dropped: null }));
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split right' }));
    fireEvent.click(tile('t2').getByRole('button', { name: 'Split down' }));
    fireEvent.click(tile('t2').getByRole('button', { name: 'Close tile' }));
    expect(onSplit.mock.calls).toEqual([
      ['t1', 'h'],
      ['t2', 'v'],
    ]);
    expect(onClose.mock.calls).toEqual([['t2']]);
    fireEvent.click(tile('t1').getByRole('tab', { name: 'p2' }));
    expect(onSelectTab).toHaveBeenCalledWith('t1', 'p2');
    expect(onFocus).toHaveBeenCalledWith('t1');
  });

  it('focus_entering_a_tile_calls_on_focus_in', () => {
    const onFocusIn = vi.fn();
    const layout = fixtureLayout({ error: null, dropped: null });
    render(
      <TileTree
        layout={layout}
        tab={firstTab(layout)}
        strip={null}
        notice={null}
        error={null}
        focusedTile="t1"
        activeTabs={{ t1: 'p1' }}
        onFocus={vi.fn()}
        onFocusIn={onFocusIn}
        onSelectTab={vi.fn()}
        onSplit={vi.fn()}
        onClose={vi.fn()}
        terminalPort={new MemoryTerminalPort()}
      />,
    );
    fireEvent.focus(tile('t2').getByRole('button', { name: 'Split down' }));
    expect(onFocusIn.mock.calls).toEqual([['t2']]);
  });

  it('cannot close the only tile', () => {
    mount(fixtureLayout({ tabs: oneTab({ type: 'tile', id: 't1', panels: [], active: null }), error: null }));
    expect((screen.getByRole('button', { name: 'Close tile' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('the tile actions are icon buttons that keep their words as name and tooltip', () => {
    mount(fixtureLayout({ error: null, dropped: null }));
    const drawings = ['Split right', 'Split down', 'Close tile'].map((name) => {
      const button = tile('t1').getByRole('button', { name });
      expect(button.title).toBe(name);
      expect(button.getAttribute('aria-label')).toBe(name);
      expect(button.textContent).toBe('');
      const icon = button.querySelector('svg');
      expect(icon?.getAttribute('aria-hidden')).toBe('true');
      return icon?.innerHTML;
    });
    expect(new Set(drawings).size).toBe(3);
  });
});

describe('TileTree with tile IDs that name inherited properties', () => {
  const handlers = () => ({
    onFocus: vi.fn(),
    onSelectTab: vi.fn(),
    onSplit: vi.fn(),
    onClose: vi.fn(),
    terminalPort: new MemoryTerminalPort(),
  });

  it.each(['__proto__', 'constructor', 'toString', 'hasOwnProperty'])(
    'renders tile %s with no active panel when no tab is set',
    (id) => {
      const props = handlers();
      render(
        <TileTree
          layout={fixtureLayout({ tabs: oneTab({ type: 'tile', id, panels: [], active: null }), error: null, dropped: null })}
          tab={firstTab(fixtureLayout({ tabs: oneTab({ type: 'tile', id, panels: [], active: null }), error: null, dropped: null }))}
          strip={null}
          notice={null}
          error={null}
          focusedTile={id}
          activeTabs={{}}
          {...props}
        />,
      );
      expect(tile(id).getByRole('tabpanel').textContent).toBe('No panels');
      expect(tile(id).queryAllByRole('tab')).toEqual([]);
      expect(document.querySelector(`[data-tile-id="${id}"]`)?.getAttribute('aria-current')).toBe('true');
      fireEvent.click(tile(id).getByRole('button', { name: 'Split right' }));
      expect(props.onSplit).toHaveBeenCalledWith(id, 'h');
    },
  );

  it('uses an own active tab stored under __proto__', () => {
    render(
      <TileTree
        layout={fixtureLayout({
          tabs: oneTab({ type: 'tile', id: '__proto__', panels: ['p1', 'p2'], active: 'p1' }),
          error: null,
          dropped: null,
        })}
        tab={firstTab(fixtureLayout({
          tabs: oneTab({ type: 'tile', id: '__proto__', panels: ['p1', 'p2'], active: 'p1' }),
          error: null,
          dropped: null,
        }))}
        strip={null}
        notice={null}
        error={null}
        focusedTile={null}
        activeTabs={dictWith(emptyDict<string>(), '__proto__', 'p2')}
        {...handlers()}
      />,
    );
    expect(tile('__proto__').getByRole('tab', { name: 'p2' }).getAttribute('aria-selected')).toBe('true');
    expect(tile('__proto__').getByRole('tabpanel').textContent).toBe('p2');
  });
});

describe('TileTree panel controls', () => {
  const summary = (id: string, lifetime: PanelSummary['lifetime']): PanelSummary => ({
    id,
    title: null,
    renderer: 'markdown',
    revision: '1' as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: null,
    lifetime,
  });

  function mountPanels(
    options: {
      offline?: OfflineReason | null;
      actionError?: string | null;
      busy?: string[];
      readOnly?: boolean;
      onAddPanel?: boolean;
    } = {},
  ) {
    const handlers = { onCloseTab: vi.fn(), onPinPanel: vi.fn() };
    const onSplit = vi.fn();
    const onClose = vi.fn();
    render(
      <TileTree
        layout={fixtureLayout({ error: null, dropped: null, readOnly: options.readOnly ?? false })}
        tab={firstTab(fixtureLayout({ error: null, dropped: null, readOnly: options.readOnly ?? false }))}
        strip={null}
        notice={null}
        error={null}
        focusedTile="t1"
        activeTabs={{ t1: 'p1' }}
        onFocus={vi.fn()}
        onSelectTab={vi.fn()}
        onSplit={onSplit}
        onClose={onClose}
        terminalPort={new MemoryTerminalPort()}
        space={{ hostId: 'h' as never, path: '/work' }}
        panelPort={new MemoryPanelPort()}
        panels={{
          session: 1,
          connected: true,
          authoritative: true,
          list: {
            space: '/work',
            panels: [summary('p1', 'scratch'), summary('p2', 'persistent')],
            closedPanels: [],
            skipped: [],
            error: null,
          },
        }}
        offline={options.offline ?? null}
        actionError={options.actionError ?? null}
        busyPanels={new Set(options.busy ?? [])}
        {...(options.onAddPanel === true ? { onAddPanel: vi.fn() } : {})}
        {...handlers}
      />,
    );
    return { ...handlers, onSplit, onClose };
  }

  const control = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement;

  it('each listed tab has a close control and only scratch tabs a pin control', () => {
    const { onCloseTab, onPinPanel } = mountPanels();
    expect(document.querySelectorAll('.tab-close')).toHaveLength(2);
    expect(document.querySelectorAll('.tab-pin')).toHaveLength(1);
    expect(screen.queryByRole('button', { name: 'Pin panel p2' })).toBeNull();
    expect(control('Close panel p1').title).toBe('Close panel');
    expect(control('Pin panel p1').title).toBe('Keep it in the project');
    fireEvent.click(control('Close panel p2'), { detail: 1 });
    fireEvent.click(control('Pin panel p1'));
    expect(onCloseTab).toHaveBeenCalledWith('t1', 'p2', 'pointer');
    // A click with no pointer came from a key on the focused ×.
    fireEvent.click(control('Close panel p2'), { detail: 0 });
    expect(onCloseTab).toHaveBeenLastCalledWith('t1', 'p2', 'key');
    expect(onPinPanel).toHaveBeenCalledWith('p1');
  });

  it('a tab × is hidden until its tab is hovered, its tab has the keyboard focus or it has the focus', () => {
    mountPanels();
    const css = stripComments(readFileSync(join(import.meta.dirname, '../../src/shell/shell.css'), 'utf8'));
    const found = /@media \(hover: hover\) \{\s*([^{}]+?)\s*\{([^{}]*)\}\s*\}/.exec(css);
    const [, selector = '', body = ''] = found ?? [];
    // Nothing that would take away its space or its place in the Tab order.
    const declared = body.split(';').map((line) => line.trim()).filter((line) => line !== '');
    expect(declared).toEqual(['opacity: 0', 'pointer-events: none']);
    expect(selector).toContain(':not(:hover)');
    expect(selector).toContain('> [role="tab"]:focus-visible');
    // :focus, not :focus-visible: a × given the focus back after a click must show.
    expect(selector).toContain('> .tab-close:focus)');
    const hidden = () => [...document.querySelectorAll(selector)].map((x) => x.getAttribute('aria-label'));
    expect(hidden()).toEqual(['Close panel p1', 'Close panel p2']);
    act(() => tile('t1').getByRole('tab', { name: 'p1' }).focus());
    expect(hidden()).toEqual(['Close panel p2']);
    act(() => control('Close panel p2').focus());
    expect(hidden()).toEqual(['Close panel p1']);
    act(() => control('Pin panel p1').focus());
    expect(hidden()).toEqual(['Close panel p1', 'Close panel p2']);
  });

  it('keeps the bar buttons in one group, in keyboard order', () => {
    mountPanels({ onAddPanel: true });
    const group = document.querySelector('[data-tile-id="t1"] .tile-actions') as HTMLElement;
    expect(group.parentElement?.className).toBe('tile-bar');
    expect([...group.querySelectorAll('button')].map((button) => button.getAttribute('aria-label'))).toEqual([
      'Add panel',
      'Split right',
      'Split down',
      'Close tile',
    ]);
  });

  it('disables a tab control while its panel is busy, and the × stays focusable', () => {
    const { onCloseTab } = mountPanels({ busy: ['p1'] });
    expect(control('Close panel p1').disabled).toBe(false);
    expect(control('Close panel p1').getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(control('Close panel p1'), { detail: 1 });
    expect(onCloseTab).not.toHaveBeenCalled();
    expect(control('Close panel p1').title).toBe('Working…');
    expect(control('Pin panel p1').disabled).toBe(true);
    expect(control('Close panel p2').disabled).toBe(false);
  });

  it('a read-only layout disables every × and Pin with its own title, and an offline title wins', () => {
    mountPanels({ readOnly: true });
    for (const name of ['Close panel p1', 'Close panel p2', 'Pin panel p1']) {
      expect(control(name).disabled, name).toBe(true);
      expect(control(name).title, name).toBe('This layout is read-only');
    }
    cleanup();
    mountPanels({ readOnly: true, offline: 'disconnected' });
    expect(control('Close panel p1').title).toBe('Host disconnected');
    expect(control('Pin panel p1').title).toBe('Host disconnected');
  });

  it('shows an action error as an alert', () => {
    mountPanels({ actionError: "Couldn't close p1: no" });
    expect(screen.getByRole('alert').textContent).toBe("Couldn't close p1: no");
    expect(document.querySelector('.panel-action-error')).not.toBeNull();
  });

  it.each(['disconnected', 'reconnecting', 'failed'] as const)(
    'an offline layout disables every edit control with its reason (%s)',
    (reason) => {
      const { onSplit } = mountPanels({ offline: reason });
      for (const name of ['Close panel p1', 'Close panel p2', 'Pin panel p1']) {
        expect(control(name).disabled).toBe(true);
        expect(control(name).title).toBe(OFFLINE_TITLE[reason]);
      }
      for (const button of screen.getAllByRole('button', { name: /^(Split right|Split down|Close tile)$/ })) {
        expect((button as HTMLButtonElement).disabled).toBe(true);
        expect(button.title).toBe(OFFLINE_TITLE[reason]);
      }
      fireEvent.click(screen.getAllByRole('button', { name: 'Split right' })[0] as HTMLElement);
      expect(onSplit).not.toHaveBeenCalled();
      expect(document.querySelector('main')?.getAttribute('data-offline')).toBe(reason);
      expect(document.querySelector('.layout-offline')?.textContent).toBe(OFFLINE_NOTICE[reason]);
      expect(tile('t1').getByRole('tab', { name: 'p2' }).hasAttribute('disabled')).toBe(false);
    },
  );

  it('a live tree has no offline mark or banner', () => {
    mountPanels();
    expect(document.querySelector('main')?.hasAttribute('data-offline')).toBe(false);
    expect(document.querySelector('.layout-offline')).toBeNull();
    expect(control('Close panel p1').disabled).toBe(false);
  });
});

describe('tile bar containment (shell.css)', () => {
  const css = stripComments(readFileSync(join(import.meta.dirname, '../../src/shell/shell.css'), 'utf8'));

  const declarations = (selector: string): string[] => {
    const rule = css
      .split('}')
      .map((block) => block.split('{'))
      .find(([head]) => head?.trim() === selector);
    expect(rule, `shell.css has a rule for ${selector}`).toBeDefined();
    return (rule?.[1] ?? '').split(';').map((line) => line.trim().replace(/\s+/g, ' '));
  };

  it('clips a tile to its own width so its bar cannot spill into a neighbour', () => {
    expect(declarations('.tile')).toEqual(
      expect.arrayContaining(['min-width: 0', 'overflow: hidden']),
    );
  });

  it('wraps the bar and its tablist instead of overflowing the tile', () => {
    expect(declarations('.tile-bar')).toContain('flex-wrap: wrap');
    expect(declarations('.tile-bar [role="tablist"]')).toEqual(
      expect.arrayContaining(['flex-wrap: wrap', 'min-width: 0']),
    );
  });

  it('never shrinks the bar under its wrapped rows, so they push the body down instead of covering it', () => {
    expect(declarations('.tile')).toContain('flex-direction: column');
    expect(declarations('.tile-bar')).toEqual(expect.arrayContaining(['flex: none', 'flex-wrap: wrap']));
    expect(declarations('.tile-body')).toEqual(expect.arrayContaining(['flex: 1 1 auto', 'min-height: 0']));
  });

  it('keeps tile buttons and tab controls at their natural size', () => {
    expect(declarations('.tile-actions > button,\n.tile-bar .tab-wrap')).toEqual(
      expect.arrayContaining(['flex: none', 'white-space: nowrap']),
    );
  });
});
