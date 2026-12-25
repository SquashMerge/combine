import { describe, expect, it } from 'vitest';
import type { BackendView, TerminalSummary } from '../../src/model/hosts';
import type { HostId } from '../../src/model/ids';
import type { LayoutNode } from '../../src/model/layout';
import { spaceFocusTarget } from '../../src/model/terminalFocus';
import { ACTIVE_TERMINAL_TAB, type TerminalTabsContext } from '../../src/model/terminalTabs';
import { HOST_A, terminal } from '../support/snapshots';

const build = terminal('t1', 'build', 'make', 'running');
const deploy = terminal('t2', 'deploy', 'ship', 'idle');
const BACKEND: BackendView = { id: 'herdr-core', instance: 'core-a' };
const PIN_2 = '.terminal/core-a/t2';

function context(over: Partial<TerminalTabsContext> = {}): TerminalTabsContext {
  const terminals: TerminalSummary[] = [build, deploy];
  return {
    hostId: HOST_A as HostId,
    hostName: 'mac',
    backend: BACKEND,
    terminals: new Map(terminals.map((t) => [t.id, t])),
    spaceTerminals: terminals,
    activeTerminal: build.id,
    ...over,
  };
}

function tile(id: string, panels: string[], active: string | null = panels[0] ?? null): LayoutNode {
  return { type: 'tile', id, panels, active };
}

const root: LayoutNode = {
  type: 'split',
  dir: 'h',
  ratio: 0.5,
  a: tile('t1', [ACTIVE_TERMINAL_TAB]),
  b: tile('t2', ['notes', PIN_2], 'notes'),
};

describe('spaceFocusTarget (#295)', () => {
  it('is the active terminal the focused tile shows on the follow-active tab', () => {
    expect(spaceFocusTarget(root, 't1', {}, context())).toEqual({ tile: 't1', terminal: 't1' });
  });

  it('is the terminal of a pinned tab the focused tile shows, the stored active tab first', () => {
    expect(spaceFocusTarget(root, 't2', { t2: PIN_2 }, context())).toEqual({ tile: 't2', terminal: 't2' });
  });

  it('is null when the focused tile shows another panel, or no panel', () => {
    expect(spaceFocusTarget(root, 't2', {}, context())).toBeNull();
    expect(spaceFocusTarget(tile('t1', []), 't1', {}, context())).toBeNull();
  });

  it('the tracker tab is no terminal', () => {
    expect(spaceFocusTarget(tile('t1', ['.tracker']), 't1', {}, context())).toBeNull();
  });

  it('is null when the follow-active tab has no active terminal', () => {
    expect(spaceFocusTarget(root, 't1', {}, context({ activeTerminal: null }))).toBeNull();
  });

  it('is null for a pinned tab that is gone or malformed, and for a tile not in the layout', () => {
    const gone = context({ terminals: new Map([[build.id, build]]) });
    expect(spaceFocusTarget(root, 't2', { t2: PIN_2 }, gone)).toBeNull();
    expect(spaceFocusTarget(tile('t1', ['.terminal/bad']), 't1', {}, context())).toBeNull();
    expect(spaceFocusTarget(root, 't9', {}, context())).toBeNull();
  });

  it("waits while a pinned tab waits for the host's first terminal list", () => {
    expect(spaceFocusTarget(root, 't2', { t2: PIN_2 }, context({ backend: null }))).toBe('wait');
  });
});
