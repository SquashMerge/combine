import { describe, expect, it } from 'vitest';
import { oneTab } from '../support/memoryLayoutPort';
import { plainText } from '../../src/model/markedText';
import type { HostView } from '../../src/model/hosts';
import type { HostId } from '../../src/model/ids';
import { spaceKeyId } from '../../src/model/space';
import type { LayoutNode } from '../../src/model/layout';
import { hasMoveTarget } from '../../src/model/tileDrop';
import type { ActionSession } from '../../src/model/terminalActions';
import type { PanelState, PanelSummary, ResultAnnouncement } from '../../src/model/panels';
import {
  type PalettePanels,
  buildPaletteEntries,
  runPaletteAction,
} from '../../src/shell/paletteEntries';
import { HOST_A, HOST_B, agent, host, snapshot, session, space, terminal } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const failed = { kind: 'failed', message: 'boom', detail: null } as const;

function samplePanels(): PalettePanels {
  const summary: PanelSummary = {
    id: 'notes',
    title: 'Notes',
    renderer: 'markdown',
    revision: '1' as PanelSummary['revision'],
    state: 'validated',
    error: null,
    createdBy: null,
    lifetime: 'persistent',
  };
  return {
    space: { hostId: HOST_A, path: '/src/alpha' },
    hostName: 'mac',
    panels: [summary],
    closedPanels: [],
    tiles: new Map([['notes', 'tile-1']]),
    focused: { tile: 'tile-1', panel: 'notes' },
    editable: true,
  };
}

function sample() {
  return snapshot([
    host('mac', HOST_A, connected, [space(HOST_A, '/src/alpha', [terminal('t1', 'first')])]),
    host('mini', HOST_B, failed, [space(HOST_B, '/src/mimir', [terminal('t2', 'remote')])]),
    host('bare', null, { kind: 'connecting' }),
  ]);
}

describe('paletteEntries', () => {
  it('lists spaces and terminals from every host', () => {
    const actions = buildPaletteEntries(sample()).map((entry) => entry.action);
    expect(actions).toContainEqual({ kind: 'switch-space', space: { hostId: HOST_A, path: '/src/alpha' } });
    expect(actions).toContainEqual({ kind: 'switch-space', space: { hostId: HOST_B, path: '/src/mimir' } });
    expect(actions).toContainEqual({
      kind: 'focus-terminal',
      space: { hostId: HOST_A, path: '/src/alpha' },
      terminalId: 't1',
    });
    expect(actions).toContainEqual({
      kind: 'focus-terminal',
      space: { hostId: HOST_B, path: '/src/mimir' },
      terminalId: 't2',
    });
  });

  it("labels a space and its terminals' details with the daemon's name for the space", () => {
    const named = snapshot([
      host('mac', HOST_A, connected, [space(HOST_A, '/src/trellis', [terminal('t1', 'claude')], 'combine')]),
    ]);
    const entries = buildPaletteEntries(named);
    const switchTo = entries.find((entry) => entry.action.kind === 'switch-space');
    expect(switchTo?.label).toBe('combine');
    expect(switchTo?.detail).toBe('mac /src/trellis');
    const focus = entries.find((entry) => entry.action.kind === 'focus-terminal');
    expect([focus?.label, focus?.detail]).toEqual(['claude', 'mac combine claude']);
  });

  it('blocked terminals of live hosts get Blocked: entries that focus them', () => {
    const blocked = snapshot([
      host('mac', HOST_A, connected, [
        space(HOST_A, '/src/zed', [terminal('t9', 'late', 'late', 'running', agent('blocked'))]),
        space(HOST_A, '/src/alpha', [
          terminal('t1', 'first', 'cmd', 'running', agent('blocked', { kind: 'permission' })),
          terminal('t2', 'second', 'cmd', 'running', agent('error')),
        ]),
      ]),
    ]);
    const entries = buildPaletteEntries(blocked);
    const mine = entries.filter((entry) => entry.id.startsWith('blocked:'));
    expect(mine.map((entry) => [entry.id, entry.label, entry.detail])).toEqual([
      [`blocked:${spaceKeyId({ hostId: HOST_A, path: '/src/alpha' })}:t1`, 'Blocked: first', 'mac alpha permission'],
      [`blocked:${spaceKeyId({ hostId: HOST_A, path: '/src/zed' })}:t9`, 'Blocked: late', 'mac zed'],
    ]);
    expect(mine[0]?.group).toBe(entries.find((entry) => entry.id.startsWith('terminal:'))?.group);
    expect(mine[0]?.action).toEqual({
      kind: 'focus-terminal',
      space: { hostId: HOST_A, path: '/src/alpha' },
      terminalId: 't1',
    });
    const order = entries.map((entry) => entry.id.split(':')[0]);
    expect(order.indexOf('blocked')).toBeGreaterThan(order.lastIndexOf('space'));
    expect(order.lastIndexOf('blocked')).toBeLessThan(order.indexOf('terminal'));
  });

  it('lists each host’s spaces, terminals and blocked terminals in the rail’s order', () => {
    const blocked = (id: string, name: string) => terminal(id, name, name, 'running', agent('blocked'));
    const listing = snapshot([
      host('mac', HOST_A, connected, [
        space(HOST_A, '/src/alpha', [blocked('t1', 'first')]),
        space(HOST_A, '/src/beta', [blocked('t2', 'second')]),
        space(HOST_A, '/src/gamma', [blocked('t3', 'third')]),
      ]),
      host('mini', HOST_B, connected, [space(HOST_B, '/src/delta'), space(HOST_B, '/src/eps')]),
    ]);
    const ids = (kind: string, orders?: ReadonlyMap<HostId, readonly string[]>) =>
      buildPaletteEntries(listing, null, null, null, false, orders)
        .filter((entry) => entry.id.startsWith(`${kind}:`))
        .map((entry) => entry.label);
    expect(ids('space')).toEqual(['alpha', 'beta', 'gamma', 'delta', 'eps']);
    const orders = new Map([
      [HOST_A, ['/src/gamma', '/src/alpha']],
      [HOST_B, ['/src/eps']],
    ]);
    expect(ids('space', orders)).toEqual(['gamma', 'alpha', 'beta', 'eps', 'delta']);
    expect(ids('terminal', orders)).toEqual(['third', 'first', 'second']);
    expect(ids('blocked', orders)).toEqual(['Blocked: third', 'Blocked: first', 'Blocked: second']);
  });

  it('a dropped host’s blocked terminals get none', () => {
    const dropped = { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1 } as const;
    const stale = snapshot([
      host('mac', HOST_A, dropped, [space(HOST_A, '/src/alpha', [terminal('t1', 'first', 'cmd', 'running', agent('blocked'))])]),
      { ...host('mini', HOST_B, connected, [space(HOST_B, '/src/mimir', [terminal('t2', 'r', 'r', 'running', agent('blocked'))])]), spacesLive: false },
    ]);
    expect(buildPaletteEntries(stale).filter((entry) => entry.id.startsWith('blocked:'))).toEqual([]);
  });

  it('every entry marks its detail and the marks flatten to detail', () => {
    for (const entry of buildPaletteEntries(sample(), samplePanels())) {
      expect(entry.detailMarked).toBeDefined();
      expect(plainText(entry.detailMarked!)).toBe(entry.detail);
    }
  });

  it('marks an untitled panel ID in its label and in the Close panel detail', () => {
    const base = samplePanels();
    const untitled = { ...base, panels: base.panels.map((panel) => ({ ...panel, title: null })) };
    const entries = buildPaletteEntries(sample(), untitled);
    const show = entries.find((entry) => entry.action.kind === 'show-panel');
    expect(show?.label).toBe('notes');
    expect(show?.labelMarked).toEqual([{ code: 'notes' }]);
    const close = entries.find((entry) => entry.action.kind === 'close-panel');
    expect(close?.detail).toBe('notes in alpha');
    expect(close?.detailMarked).toEqual([{ code: 'notes' }, ' in ', { code: 'alpha' }]);

    const titled = buildPaletteEntries(sample(), base);
    expect(titled.find((entry) => entry.action.kind === 'show-panel')?.labelMarked).toBe('Notes');
    expect(titled.find((entry) => entry.action.kind === 'close-panel')?.detailMarked).toEqual([
      'Notes',
      ' in ',
      { code: 'alpha' },
    ]);
  });

  it('marks the paths, folders and commands in each detail', () => {
    const codes = (kind: string) =>
      buildPaletteEntries(sample(), samplePanels())
        .filter((entry) => entry.action.kind === kind)
        .map((entry) =>
          Array.isArray(entry.detailMarked)
            ? entry.detailMarked.flatMap((part) => (typeof part === 'string' ? [] : [part.code]))
            : [],
        );
    expect(codes('switch-space')).toEqual([['/src/alpha'], ['/src/mimir']]);
    expect(codes('focus-terminal')).toEqual([
      ['alpha', 'first'],
      ['mimir', 'remote'],
    ]);
    expect(codes('show-panel')).toEqual([['alpha']]);
    expect(codes('close-panel')).toEqual([['alpha']]);
    expect(codes('show-active-terminal')).toEqual([['alpha']]);
    expect(codes('retry-host')).toEqual([[]]);
  });

  it('retry keyed by host name for failed hosts only', () => {
    const retries = buildPaletteEntries(sample()).filter((e) => e.action.kind === 'retry-host');
    expect(retries.map((entry) => entry.label)).toEqual(['Retry mini']);
    expect(retries[0]?.action).toEqual({ kind: 'retry-host', hostName: 'mini' });
    const calls: string[] = [];
    runPaletteAction(retries[0]!.action, {
      onSelectSpace: () => {},
      onSelectTerminal: () => {},
      onRetryHost: (name) => calls.push(name),
    });
    expect(calls).toEqual(['mini']);
  });

  it('no new-terminal or open-folder entries', () => {
    const entries = buildPaletteEntries(sample());
    expect(entries.every((e) => ['switch-space', 'focus-terminal', 'retry-host'].includes(e.action.kind))).toBe(true);
    expect(entries.some((e) => /new terminal|open folder/i.test(e.label))).toBe(false);
  });

  describe('panels', () => {
    const alpha = { hostId: HOST_A, path: '/src/alpha' };

    function summary(
      id: string,
      title: string | null,
      state: PanelState = 'validated',
      lifetime: PanelSummary['lifetime'] = 'persistent',
    ): PanelSummary {
      return {
        id,
        title,
        renderer: 'markdown',
        revision: '1' as PanelSummary['revision'],
        state,
        error: null,
        createdBy: null,
        lifetime,
      };
    }

    function panels(over: Partial<PalettePanels> = {}): PalettePanels {
      return {
        space: alpha,
        hostName: 'mac',
        closedPanels: [],
        panels: [summary('notes', 'Notes'), summary('plain', null, 'validated'), summary('wip', 'Wip', 'validated_parser_only', 'scratch')],
        tiles: new Map([
          ['notes', 'tile-1'],
          ['wip', 'tile-1'],
        ]),
        focused: { tile: 'tile-1', panel: 'wip' },
        editable: true,
        ...over,
      };
    }

    const panelEntries = (p: PalettePanels) =>
      buildPaletteEntries(sample(), p).filter((e) => e.action.kind === 'show-panel');

    it("lists the watched space's panels with title or ID and a detail naming space, renderer and state", () => {
      const entries = panelEntries(panels());
      expect(entries.map((e) => e.label)).toEqual(['Notes', 'plain', 'Wip']);
      expect(entries[0]?.detail).toBe('mac alpha markdown validated');
      expect(entries[2]?.detail).toBe('mac alpha markdown validated parser only');
      expect(entries[0]?.action).toEqual({ kind: 'show-panel', space: alpha, panel: 'notes', tile: 'tile-1' });
    });

    it('marks a panel in no tile', () => {
      const [, plain] = panelEntries(panels());
      expect(plain?.detail).toBe('mac alpha markdown validated, not in a tile');
      expect(plain?.action).toEqual({ kind: 'show-panel', space: alpha, panel: 'plain', tile: null });
    });

    it('omits removed panels', () => {
      const entries = panelEntries(panels({ panels: [summary('gone', 'Gone', 'removed'), summary('notes', 'Notes')] }));
      expect(entries.map((e) => e.label)).toEqual(['Notes']);
    });

    it('puts panel actions first and panels before hosts', () => {
      const entries = buildPaletteEntries(sample(), panels());
      const kinds = entries.map((e) => e.action.kind);
      expect(kinds).toEqual([
        'close-panel',
        'pin-panel',
        'add-panel',
        'open-file',
        'show-active-terminal',
        'switch-space',
        'switch-space',
        'focus-terminal',
        'focus-terminal',
        'show-panel',
        'show-panel',
        'show-panel',
        'retry-host',
      ]);
      expect(entries[0]).toMatchObject({
        label: 'Close panel',
        detail: 'Wip in alpha',
        action: { kind: 'close-panel', space: alpha, panel: 'wip' },
      });
      expect(entries[1]).toMatchObject({ label: 'Pin panel', action: { kind: 'pin-panel', panel: 'wip' } });
    });

    it('offers Add panel for the focused tile, even one that shows nothing', () => {
      const entry = (p: PalettePanels) => buildPaletteEntries(sample(), p).find((e) => e.action.kind === 'add-panel');
      expect(entry(panels())).toMatchObject({
        label: 'Add panel…',
        detail: 'in alpha',
        action: { kind: 'add-panel', space: alpha, tile: 'tile-1' },
      });
      expect(entry(panels({ focused: null, focusedTile: 'tile-2' }))?.action).toEqual({
        kind: 'add-panel',
        space: alpha,
        tile: 'tile-2',
      });
      expect(entry(panels({ focused: null, focusedTile: null }))).toBeUndefined();
    });

    it('runs Add panel on its handler with the opener', () => {
      const calls: [string, string][] = [];
      const base = { onSelectSpace: () => {}, onSelectTerminal: () => {}, onRetryHost: () => {} };
      const action = { kind: 'add-panel', space: alpha, tile: 'tile-1' } as const;
      runPaletteAction(action, { ...base, onAddPanel: (_space, tile, opener) => calls.push([tile, opener]) }, 'key');
      runPaletteAction(action, base);
      expect(calls).toEqual([['tile-1', 'key']]);
    });

    it('offers Open file for the focused tile and runs it on its handler', () => {
      const entry = (p: PalettePanels) => buildPaletteEntries(sample(), p).find((e) => e.action.kind === 'open-file');
      const action = { kind: 'open-file', space: alpha, tile: 'tile-1' } as const;
      expect(entry(panels())).toMatchObject({ label: 'Open file…', detail: 'in alpha', action });
      expect(entry(panels({ focused: null, focusedTile: null }))).toBeUndefined();
      const calls: string[] = [];
      const base = { onSelectSpace: () => {}, onSelectTerminal: () => {}, onRetryHost: () => {} };
      runPaletteAction(action, { ...base, onOpenFile: (_space, tile) => calls.push(tile) }, 'key');
      runPaletteAction(action, base);
      expect(calls).toEqual(['tile-1']);
    });

    const moveEntries = (p: PalettePanels) =>
      buildPaletteEntries(sample(), p).filter((e) => e.action.kind === 'move-panel' || e.action.kind === 'move-tile');

    it('offers Move panel to… and Move tile to… after the other panel actions', () => {
      const entries = buildPaletteEntries(sample(), panels({ canMove: { tab: true, tile: true } }));
      expect(entries.map((e) => e.action.kind).slice(0, 7)).toEqual([
        'close-panel',
        'pin-panel',
        'add-panel',
        'open-file',
        'show-active-terminal',
        'move-panel',
        'move-tile',
      ]);
      expect(entries[5]).toMatchObject({
        id: `move-panel:${spaceKeyId(alpha)}:tile-1:wip`,
        label: 'Move panel to…',
        detail: 'Wip in alpha',
        action: { kind: 'move-panel', space: alpha, tile: 'tile-1', panel: 'wip' },
      });
      expect(entries[6]).toMatchObject({
        id: `move-tile:${spaceKeyId(alpha)}:tile-1`,
        label: 'Move tile to…',
        detail: 'in alpha',
        action: { kind: 'move-tile', space: alpha, tile: 'tile-1' },
      });
      expect(entries[5]?.group).toBe(entries[0]?.group);
    });

    it("names a terminal tab by its label in Move panel to…", () => {
      const [move] = moveEntries(
        panels({
          focused: { tile: 'tile-1', panel: '.terminal/i/t1', label: 'claude' },
          canMove: { tab: true, tile: false },
        }),
      );
      expect(move).toMatchObject({ label: 'Move panel to…', detail: 'claude in alpha' });
    });

    it('offers no move entry offline or read-only', () => {
      expect(moveEntries(panels({ canMove: { tab: true, tile: true }, editable: false }))).toEqual([]);
    });

    it('offers no move entry with nowhere to move', () => {
      const lone: LayoutNode = { type: 'tile', id: 'tile-1', panels: ['wip'], active: 'wip' };
      const canMove = {
        tab: hasMoveTarget(oneTab(lone), { kind: 'tab', tile: 'tile-1', panel: 'wip' }),
        tile: hasMoveTarget(oneTab(lone), { kind: 'tile', tile: 'tile-1', shown: 'wip' }),
      };
      expect(moveEntries(panels({ canMove }))).toEqual([]);
    });

    it('runs the move entries on their handlers with the opener', () => {
      const calls: string[][] = [];
      const base = { onSelectSpace: () => {}, onSelectTerminal: () => {}, onRetryHost: () => {} };
      const handlers = {
        ...base,
        onMovePanel: (_space: unknown, tile: string, panel: string, opener: string) => calls.push([tile, panel, opener]),
        onMoveTile: (_space: unknown, tile: string, opener: string) => calls.push([tile, opener]),
      };
      runPaletteAction({ kind: 'move-panel', space: alpha, tile: 'tile-1', panel: 'wip' }, handlers, 'key');
      runPaletteAction({ kind: 'move-tile', space: alpha, tile: 'tile-1' }, handlers);
      expect(calls).toEqual([
        ['tile-1', 'wip', 'key'],
        ['tile-1', 'pointer'],
      ]);
    });

    it('offers Pin panel only for a scratch panel', () => {
      const kinds = buildPaletteEntries(sample(), panels({ focused: { tile: 'tile-1', panel: 'notes' } })).map(
        (e) => e.action.kind,
      );
      expect(kinds).toContain('close-panel');
      expect(kinds).not.toContain('pin-panel');
    });

    it('offers Show all fields for a panel of records, but no chart and no object', () => {
      const plugin = (records: number, recordType = 'acme/item@1', kind: { id: string; hash: string } | null = null): PanelSummary => ({
        ...summary('notes', 'Notes'), renderer: 'records',
        plugin: { reference: 'acme@1/items', kind, manifestHash: 'm', refresh: null,
          announcement: { records, recordType } as unknown as ResultAnnouncement },
      });
      const offered = (panel: PanelSummary) => buildPaletteEntries(sample(), panels({
        panels: [panel], focused: { tile: 'tile-1', panel: 'notes' },
      })).filter((e) => e.action.kind === 'show-fields').map((e) => [e.label, e.detail, e.action]);
      expect(offered(plugin(2))).toEqual([['Show all fields', 'Notes in alpha', { kind: 'show-fields', space: alpha, panel: 'notes' }]]);
      expect([offered(plugin(0)), offered(plugin(2, 'combine/series@1')), offered(plugin(2, 'combine/object@1')), offered(summary('notes', 'Notes'))]).toEqual([[], [], [], []]);
      expect(offered({ ...summary('notes', 'Notes'), renderer: 'records' })).toHaveLength(1);
      // A kind's own View of them can leave fields out.
      expect(offered(plugin(2, 'combine/object@1', { id: 'acme/release@1', hash: 'h' }))).toHaveLength(1);
    });

    it('offers Close panel for a focused tab missing from the list', () => {
      const entries = buildPaletteEntries(sample(), panels({ focused: { tile: 'tile-1', panel: 'ghost' } }));
      expect(entries[0]).toMatchObject({ label: 'Close panel', detail: 'ghost in alpha' });
    });

    it('an offline layout offers no close, pin or place entries', () => {
      const entries = buildPaletteEntries(sample(), panels({ editable: false }));
      const kinds = entries.map((e) => e.action.kind);
      expect(kinds).not.toContain('close-panel');
      expect(kinds).not.toContain('pin-panel');
      expect(kinds).not.toContain('add-panel');
      expect(kinds).not.toContain('open-file');
      expect(entries.filter((e) => e.action.kind === 'show-panel').map((e) => e.label)).toEqual(['Notes', 'Wip']);
    });

    const closedEntries = (p: PalettePanels) =>
      buildPaletteEntries(sample(), p).filter((e) => e.action.kind === 'reopen-panel');

    it('closed panels are listed with closed in their detail', () => {
      const entries = closedEntries(
        panels({
          closedPanels: [
            { id: 'old', title: 'Old diagram', renderer: 'mermaid' },
            { id: 'plain', title: null, renderer: 'markdown' },
          ],
        }),
      );
      expect(entries.map((e) => e.label)).toEqual(['Old diagram', 'plain']);
      expect(entries.map((e) => e.detail)).toEqual(['mac alpha mermaid closed', 'mac alpha markdown closed']);
      expect(entries.map((e) => e.id)).toEqual([`closed-panel:${spaceKeyId(alpha)}:old`, `closed-panel:${spaceKeyId(alpha)}:plain`]);
      expect(entries[1]?.labelMarked).toEqual([{ code: 'plain' }]);
      expect(entries[0]?.action).toEqual({ kind: 'reopen-panel', space: alpha, panel: 'old', tile: 'tile-1' });
    });

    it('closed panels follow the live panels by ID', () => {
      const entries = buildPaletteEntries(
        sample(),
        panels({
          closedPanels: [
            { id: 'a-closed', title: null, renderer: 'markdown' },
            { id: 'b-closed', title: null, renderer: 'markdown' },
          ],
        }),
      );
      const kinds = entries.map((e) => e.action.kind);
      const firstClosed = kinds.indexOf('reopen-panel');
      expect(kinds.slice(firstClosed - 3, firstClosed)).toEqual(['show-panel', 'show-panel', 'show-panel']);
      expect(entries.filter((e) => e.action.kind === 'reopen-panel').map((e) => e.label)).toEqual(['a-closed', 'b-closed']);
      expect(kinds.slice(firstClosed)).toEqual(['reopen-panel', 'reopen-panel', 'retry-host']);
    });

    it("closed panels aren't offered while the layout can't be edited", () => {
      expect(closedEntries(panels({ editable: false, closedPanels: [{ id: 'old', title: null, renderer: 'markdown' }] }))).toEqual([]);
    });

    it('running a closed panel entry reopens it in the focused tile', () => {
      const calls: [string, string | null][] = [];
      const base = { onSelectSpace: () => {}, onSelectTerminal: () => {}, onRetryHost: () => {} };
      const closedPanels = [{ id: 'old', title: null, renderer: 'markdown' as const }];
      const run = (p: PalettePanels) => {
        const entry = closedEntries(p)[0];
        if (entry === undefined) throw new Error('no entry');
        runPaletteAction(entry.action, { ...base, onReopenPanel: (_space, panel, tile) => calls.push([panel, tile]) });
        runPaletteAction(entry.action, base);
      };
      run(panels({ closedPanels }));
      run(panels({ closedPanels, focused: null, focusedTile: 'tile-2' }));
      run(panels({ closedPanels, focused: null, focusedTile: null }));
      expect(calls).toEqual([
        ['old', 'tile-1'],
        ['old', 'tile-2'],
        ['old', null],
      ]);
    });

    it('show_the_active_terminal_here', () => {
      const find = (p: PalettePanels) =>
        buildPaletteEntries(sample(), p).find((e) => e.action.kind === 'show-active-terminal');
      expect(find(panels())).toMatchObject({
        label: 'Show the active terminal here',
        detail: 'in alpha',
        action: { kind: 'show-active-terminal', space: alpha, tile: 'tile-1' },
      });
      expect(find(panels({ focused: { tile: 'tile-1', panel: '.active-terminal' } }))).toBeUndefined();
      expect(find(panels({ editable: false }))).toBeUndefined();
      expect(find(panels({ focused: null, focusedTile: 'tile-2' }))?.action).toMatchObject({ tile: 'tile-2' });
    });

    it('show_the_tracker_here', () => {
      const find = (p: PalettePanels) => buildPaletteEntries(sample(), p).find((e) => e.action.kind === 'show-tracker');
      const entry = find(panels({ tracker: true }));
      expect(entry).toMatchObject({
        label: 'Show the tracker here', detail: 'in alpha', action: { kind: 'show-tracker', space: alpha, tile: 'tile-1' },
      });
      expect(find(panels())).toBeUndefined();
      expect(find(panels({ tracker: true, editable: false }))).toBeUndefined();
      expect(find(panels({ tracker: true, focused: { tile: 'tile-1', panel: '.tracker' } }))).toBeUndefined();
      expect(find(panels({ tracker: true, focused: null, focusedTile: 'tile-2' }))?.action).toMatchObject({ tile: 'tile-2' });
    });

    it('show_the_web_pages_here', () => {
      const find = (p: PalettePanels) => buildPaletteEntries(sample(), p).find((e) => e.action.kind === 'show-web');
      expect(find(panels({ web: true }))).toMatchObject({
        label: 'Show the web pages here', detail: 'in alpha', action: { kind: 'show-web', space: alpha, tile: 'tile-1' },
      });
      expect(find(panels())).toBeUndefined();
      expect(find(panels({ web: true, editable: false }))).toBeUndefined();
      expect(find(panels({ web: true, focused: { tile: 'tile-1', panel: '.web' } }))).toBeUndefined();
    });

    it('names a focused terminal tab by its label in the Close panel detail', () => {
      const entries = buildPaletteEntries(
        sample(),
        panels({ focused: { tile: 'tile-1', panel: '.active-terminal', label: 'Active: build' } }),
      );
      expect(entries[0]).toMatchObject({ label: 'Close panel', detail: 'Active: build in alpha' });
    });

    it('runs the show-active-terminal handler', () => {
      const calls: string[] = [];
      const entry = buildPaletteEntries(sample(), panels()).find((e) => e.action.kind === 'show-active-terminal');
      const base = { onSelectSpace: () => {}, onSelectTerminal: () => {}, onRetryHost: () => {} };
      if (entry === undefined) throw new Error('no entry');
      runPaletteAction(entry.action, { ...base, onShowActiveTerminal: (_s, tile) => calls.push(tile) });
      runPaletteAction(entry.action, base);
      expect(calls).toEqual(['tile-1']);
    });

    it('lists what it listed before with no panels argument', () => {
      const kinds = buildPaletteEntries(sample()).map((e) => e.action.kind);
      expect(kinds).toEqual(['switch-space', 'switch-space', 'focus-terminal', 'focus-terminal', 'retry-host']);
    });

    it('runs the panel handlers, and a missing handler is a no-op', () => {
      const calls: string[] = [];
      const handlers = {
        onSelectSpace: () => {},
        onSelectTerminal: () => {},
        onRetryHost: () => {},
        onShowPanel: (_s: unknown, panel: string, tile: string | null) => calls.push(`show ${panel} ${tile}`),
        onClosePanel: (_s: unknown, panel: string) => calls.push(`close ${panel}`),
        onPinPanel: (_s: unknown, panel: string) => calls.push(`pin ${panel}`),
      };
      for (const entry of buildPaletteEntries(sample(), panels())) {
        if (['show-panel', 'close-panel', 'pin-panel'].includes(entry.action.kind)) {
          runPaletteAction(entry.action, handlers);
          runPaletteAction(entry.action, { ...handlers, onShowPanel: undefined, onClosePanel: undefined, onPinPanel: undefined });
        }
      }
      expect(calls).toEqual(['close wip', 'pin wip', 'show notes tile-1', 'show plain null', 'show wip tile-1']);
    });
  });
  describe('add terminal', () => {
    const alpha = { hostId: HOST_A, path: '/src/alpha' };
    const base = { onSelectSpace: () => {}, onSelectTerminal: () => {}, onRetryHost: () => {} };

    it('lists one Add terminal entry for the given space, first among the actions', () => {
      const entries = buildPaletteEntries(sample(), null, alpha);
      const added = entries.filter((e) => e.action.kind === 'add-terminal');
      expect(added).toEqual([
        {
          id: `add-terminal:${HOST_A}:/src/alpha`,
          group: 0,
          label: 'Add terminal',
          detail: 'in alpha',
          detailMarked: ['in ', { code: 'alpha' }],
          action: { kind: 'add-terminal', space: alpha },
        },
      ]);
      expect(entries[0]?.action.kind).toBe('add-terminal');
    });

    it('has no entry without a space', () => {
      const kinds = buildPaletteEntries(sample(), null, null).map((e) => e.action.kind);
      expect(kinds).not.toContain('add-terminal');
    });

    it('runs the add-terminal handler, and nothing else', () => {
      const calls: string[] = [];
      const entry = buildPaletteEntries(sample(), null, alpha).find((e) => e.action.kind === 'add-terminal');
      if (entry === undefined) throw new Error('no entry');
      runPaletteAction(entry.action, { ...base, onAddTerminal: (space) => calls.push(space.path) });
      runPaletteAction(entry.action, base);
      expect(calls).toEqual(['/src/alpha']);
    });
  });

  describe('terminal actions', () => {
    const alpha = { hostId: HOST_A, path: '/src/alpha' };
    const listing = (connection: Parameters<typeof host>[2] = connected, spacesLive?: boolean) => {
      const base = host(
        'mac',
        HOST_A,
        connection,
        [
          space(HOST_A, '/src/alpha', [
            terminal('t1', 'first', 'sh', 'running'),
            terminal('t2', 'second', 'make', 'exited'),
            terminal('t3', 'third', 'sh', 'waiting'),
            terminal('t4', 'fourth', 'sh', 'idle'),
          ]),
          space(HOST_A, '/src/zed', [terminal('t5', 'other', 'sh', 'running')]),
        ],
        { id: 'herdr-core', instance: 'core-a' },
      );
      return snapshot([spacesLive === undefined ? base : { ...base, spacesLive }]);
    };
    const SESSION = { connectionNumber: '1', instance: 'core-a' } as never as ActionSession;
    const at = JSON.stringify(['1', 'core-a']);
    const mine = (entries: ReturnType<typeof buildPaletteEntries>) =>
      entries.filter((entry) => /^(end|remove)-terminal:/.test(entry.id));

    it('a list kept from the last connection offers no End or Remove', () => {
      expect(mine(buildPaletteEntries(listing(connected, false), null, null, alpha))).toEqual([]);
    });

    it('the terminal-action space lists End terminal…: and Remove terminal: entries with host, folder and command', () => {
      const entries = mine(buildPaletteEntries(listing(), null, null, alpha));
      expect(entries.map((entry) => [entry.id, entry.label, entry.detail])).toEqual([
        [`end-terminal:${spaceKeyId(alpha)}:t1:${at}`, 'End terminal…: first', 'mac alpha sh'],
        [`remove-terminal:${spaceKeyId(alpha)}:t2:${at}`, 'Remove terminal: second', 'mac alpha make'],
      ]);
      expect(entries.map((entry) => entry.action)).toEqual([
        { kind: 'end-terminal', space: alpha, terminalId: 't1', session: SESSION },
        { kind: 'remove-terminal', space: alpha, terminalId: 't2', session: SESSION },
      ]);
      const focus = buildPaletteEntries(listing(), null, null, alpha).find((entry) => entry.id.startsWith('terminal:'));
      expect(entries[0]?.group).toBe(focus?.group);
      expect(entries[0]?.detailMarked).toEqual(['mac ', { code: 'alpha' }, ' ', { code: 'sh' }]);
    });

    it('no terminal-action entries for a null space, another space or a disconnected host', () => {
      expect(mine(buildPaletteEntries(listing()))).toEqual([]);
      expect(mine(buildPaletteEntries(listing(), null, null, null))).toEqual([]);
      expect(mine(buildPaletteEntries(listing(), null, null, { hostId: HOST_B, path: '/src/alpha' }))).toEqual([]);
      expect(
        mine(buildPaletteEntries(listing({ kind: 'reconnecting', attempt: 1 }), null, null, alpha)),
      ).toEqual([]);
    });

    it('an entry’s ID, which keys its option, changes with the session', () => {
      const ids = (change: Partial<HostView>) => {
        const [base] = listing().hosts;
        const changed = snapshot([{ ...(base as HostView), ...change }]);
        return mine(buildPaletteEntries(changed, null, null, alpha)).map((entry) => entry.id);
      };
      const now = ids({});
      expect(ids({ connectionNumber: '2' as never })).not.toEqual(expect.arrayContaining([now[0]]));
      expect(ids({ backend: { id: 'herdr-core', instance: 'core-b' } })).not.toEqual(
        expect.arrayContaining([now[0]]),
      );
      expect(ids({})).toEqual(now);
    });

    const subscribedListing = (spacesLive = true) =>
      snapshot([
        {
          ...host(
            'mac',
            HOST_A,
            connected,
            [
              space(HOST_A, '/src/alpha', [
                terminal('t1', 'first', 'sh', 'running', null, 'prompt'),
                terminal('t2', 'second', 'make', 'exited', null, 'stream'),
                terminal('t3', 'third', 'sh', 'idle'),
              ]),
            ],
            { id: 'herdr-core', instance: 'core-a' },
          ),
          spacesLive,
        },
      ]);
    const stops = (entries: ReturnType<typeof buildPaletteEntries>) =>
      entries.filter((entry) => entry.id.startsWith('stop-events:'));

    it('stop_events_is_listed_for_subscribed_terminals', () => {
      const entries = stops(buildPaletteEntries(subscribedListing(), null, null, alpha));
      expect(entries.map((entry) => [entry.id, entry.label, entry.detail])).toEqual([
        [`stop-events:${spaceKeyId(alpha)}:t1:${at}`, 'Stop events: first', 'mac alpha sh'],
        [`stop-events:${spaceKeyId(alpha)}:t2:${at}`, 'Stop events: second', 'mac alpha make'],
      ]);
      expect(entries.map((entry) => entry.action)).toEqual([
        { kind: 'stop-events', space: alpha, target: 't1', session: SESSION },
        { kind: 'stop-events', space: alpha, target: 't2', session: SESSION },
      ]);
      const focus = buildPaletteEntries(subscribedListing(), null, null, alpha).find((entry) =>
        entry.id.startsWith('terminal:'),
      );
      expect(entries[0]?.group).toBe(focus?.group);
      expect(entries[0]?.detailMarked).toEqual(['mac ', { code: 'alpha' }, ' ', { code: 'sh' }]);
    });

    it('no_stop_events_without_terminal_actions_or_a_live_host', () => {
      expect(stops(buildPaletteEntries(subscribedListing()))).toEqual([]);
      expect(stops(buildPaletteEntries(subscribedListing(), null, null, null))).toEqual([]);
      expect(stops(buildPaletteEntries(subscribedListing(false), null, null, alpha))).toEqual([]);
      expect(stops(buildPaletteEntries(listing(), null, null, alpha))).toEqual([]);
    });

    it('stop_events_is_listed_for_each_session_with_no_terminal', () => {
      const listed = space(HOST_A, '/src/alpha', [terminal('t1', 'first', 'sh', 'running', null, 'inbox')], 'alpha', [
        session('s12', 'Fix the build'),
        session('s13'),
      ]);
      const elsewhere = space(HOST_A, '/src/zed', [], 'zed', [session('s14', 'Other space')]);
      const shown = snapshot([host('mac', HOST_A, connected, [listed, elsewhere], { id: 'herdr-core', instance: 'core-a' })]);
      const entries = stops(buildPaletteEntries(shown, null, null, alpha));
      expect(entries.map((entry) => [entry.id, entry.label, entry.detail])).toEqual([
        [`stop-events:${spaceKeyId(alpha)}:t1:${at}`, 'Stop events: first', 'mac alpha sh'],
        [`stop-events:${spaceKeyId(alpha)}:session:s12:${at}`, 'Stop events: Fix the build (OpenCode)', 'mac alpha'],
        [`stop-events:${spaceKeyId(alpha)}:session:s13:${at}`, 'Stop events: OpenCode session', 'mac alpha'],
      ]);
      expect(entries[1]?.action).toEqual({
        kind: 'stop-events',
        space: alpha,
        target: { session: 's12' },
        session: SESSION,
      });
      expect(entries[1]?.group).toBe(entries[0]?.group);
      const [live] = shown.hosts;
      const kept = snapshot([{ ...(live as HostView), spacesLive: false }]);
      expect(stops(buildPaletteEntries(kept, null, null, alpha))).toEqual([]);
    });

    it('run_palette_action_stop_events_calls_onStopEvents', () => {
      const calls: unknown[] = [];
      const handlers = {
        onSelectSpace: () => undefined,
        onSelectTerminal: () => undefined,
        onRetryHost: () => undefined,
        onStopEvents: (...args: unknown[]) => calls.push(args),
      };
      runPaletteAction({ kind: 'stop-events', space: alpha, target: 't1' as never, session: SESSION }, handlers, 'key');
      runPaletteAction(
        { kind: 'stop-events', space: alpha, target: 't1' as never, session: SESSION },
        { onSelectSpace: () => undefined, onSelectTerminal: () => undefined, onRetryHost: () => undefined },
      );
      expect(calls).toEqual([[alpha, 't1', SESSION]]);
    });

    it('runPaletteAction passes the opener and the entry’s session to onEndTerminal and onRemoveTerminal', () => {
      const calls: unknown[] = [];
      const handlers = {
        onSelectSpace: () => undefined,
        onSelectTerminal: () => undefined,
        onRetryHost: () => undefined,
        onEndTerminal: (...args: unknown[]) => calls.push(['end', ...args]),
        onRemoveTerminal: (...args: unknown[]) => calls.push(['remove', ...args]),
      };
      const session = SESSION;
      runPaletteAction({ kind: 'end-terminal', space: alpha, terminalId: 't1' as never, session }, handlers, 'key');
      runPaletteAction({ kind: 'end-terminal', space: alpha, terminalId: 't1' as never, session }, handlers);
      runPaletteAction(
        { kind: 'remove-terminal', space: alpha, terminalId: 't2' as never, session },
        handlers,
        'key',
      );
      expect(calls).toEqual([
        ['end', alpha, 't1', 'key', SESSION],
        ['end', alpha, 't1', 'pointer', SESSION],
        ['remove', alpha, 't2', SESSION],
      ]);
    });
  });

  describe('Settings entry', () => {
    it('is absent by default and added last with includeSettings', () => {
      const labels = (entries: ReturnType<typeof buildPaletteEntries>) => entries.map((entry) => entry.label);
      expect(labels(buildPaletteEntries(sample()))).not.toContain('Settings…');
      const entries = buildPaletteEntries(sample(), null, null, null, true);
      const last = entries.at(-1);
      expect(last).toMatchObject({
        id: 'settings',
        label: 'Settings…',
        detail: 'Theme and fonts',
        group: 5,
        action: { kind: 'open-settings' },
      });
      expect(entries.filter((entry) => entry.id === 'settings')).toHaveLength(1);
    });

    it('runs onOpenSettings, and nothing without it', () => {
      const calls: string[] = [];
      const handlers = {
        onSelectSpace: () => undefined,
        onSelectTerminal: () => undefined,
        onRetryHost: () => undefined,
        onOpenSettings: () => calls.push('settings'),
      };
      runPaletteAction({ kind: 'open-settings' }, handlers);
      expect(calls).toEqual(['settings']);
      const { onOpenSettings: _unused, ...without } = handlers;
      expect(() => runPaletteAction({ kind: 'open-settings' }, without)).not.toThrow();
    });
  });
});

describe('layout tab entries', () => {
  const tabs = [{ id: 'lt-1', label: 'Review' }, { id: 'lt-2', label: 'Tab 3' }];
  const goTo = (panels: PalettePanels) =>
    buildPaletteEntries(sample(), panels).filter((entry) => entry.action.kind === 'go-to-tab');

  it('offers each tab not shown, in order, with its folder', () => {
    const entries = goTo({ ...samplePanels(), otherTabs: tabs });
    expect(entries.map((entry) => [entry.label, entry.detail])).toEqual([
      ['Go to tab: Review', 'in alpha'],
      ['Go to tab: Tab 3', 'in alpha'],
    ]);
    expect(entries[0]?.action).toEqual({ kind: 'go-to-tab', space: { hostId: HOST_A, path: '/src/alpha' }, tab: 'lt-1' });
  });

  it('offers them while the layout cannot be changed', () => {
    expect(goTo({ ...samplePanels(), editable: false, otherTabs: tabs })).toHaveLength(2);
  });

  it('come before the panel actions, with the shown tab\'s own first', () => {
    const tabActions = { shown: 'main', add: true, close: true };
    const entries = buildPaletteEntries(sample(), { ...samplePanels(), otherTabs: tabs, tabActions });
    expect(entries.slice(0, 6).map((entry) => entry.action.kind)).toEqual([
      'new-tab', 'rename-tab', 'close-tab', 'go-to-tab', 'go-to-tab', 'close-panel',
    ]);
  });

  it('offers none without other tabs', () => {
    expect(goTo(samplePanels())).toEqual([]);
  });
});

describe('the shown layout tab\'s entries', () => {
  const entries = (tabActions: PalettePanels['tabActions']) =>
    buildPaletteEntries(sample(), { ...samplePanels(), tabActions })
      .filter((entry) => ['new-tab', 'rename-tab', 'close-tab'].includes(entry.action.kind));

  it('offers New tab, Rename tab and Close tab, each only when it can be done', () => {
    expect(entries({ shown: 'lt-1', add: true, close: true }).map((e) => [e.label, e.detail])).toEqual([
      ['New tab', 'in alpha'], ['Rename tab…', 'in alpha'], ['Close tab…', 'in alpha'],
    ]);
    expect(entries({ shown: 'main', add: false, close: false }).map((e) => e.label)).toEqual(['Rename tab…']);
    expect(entries(undefined)).toEqual([]);
  });
});
