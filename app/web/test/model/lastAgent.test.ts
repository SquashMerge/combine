import { describe, expect, it } from 'vitest';
import type { HostView } from '../../src/model/hosts';
import type { HostId, TermId } from '../../src/model/ids';
import type { LayoutNode } from '../../src/model/layout';
import { type LastAgents, currentLastAgent, noteFocusedTerminal, shownTerminal } from '../../src/model/lastAgent';
import type { TerminalTabsContext } from '../../src/model/terminalTabs';
import { HOST_A, agent, host, space, terminal } from '../support/snapshots';

const claude = terminal('hc:t1', 'claude', 'claude', 'running', agent('idle'));
const shell = terminal('hc:t2', 'shell');
const done = terminal('hc:t3', 'done', 'claude', 'exited', agent('done'));
const SPACE = { hostId: HOST_A as HostId, path: '/work' };
const ID = `${HOST_A}:/work`;
const empty: LastAgents = new Map();

function liveHost(terminals = [claude, shell, done], instance: string | null = 'core-a'): HostView {
  return host('mac', HOST_A as HostId, { kind: 'connected' }, [space(HOST_A as HostId, '/work', terminals)], {
    id: 'herdr-core',
    instance,
  });
}

const recorded = (instance: string | null = 'core-a'): LastAgents =>
  new Map([[ID, { terminal: claude.id, instance }]]);

describe('shownTerminal', () => {
  const root: LayoutNode = {
    type: 'split',
    dir: 'h',
    ratio: 0.5,
    a: { type: 'tile', id: 't1', panels: ['.terminal/core-a/hc:t1', 'p1'], active: null },
    b: { type: 'tile', id: 't2', panels: ['.active-terminal'], active: null },
  };
  const ctx = (over: Partial<TerminalTabsContext> = {}): TerminalTabsContext => ({
    hostId: HOST_A as HostId,
    hostName: 'mac',
    backend: { id: 'herdr-core', instance: 'core-a' },
    terminals: new Map([claude, shell].map((t) => [t.id, t])),
    spaceTerminals: [claude, shell],
    activeTerminal: shell.id,
    ...over,
  });

  it('reads_the_pinned_and_follow_active_tabs', () => {
    expect(shownTerminal(root, 't1', {}, ctx())).toBe(claude);
    expect(shownTerminal(root, 't2', {}, ctx())).toBe(shell);
    expect(shownTerminal(root, 't1', { t1: 'p1' }, ctx())).toBeNull();
    expect(shownTerminal(root, 't9', {}, ctx())).toBeNull();
    expect(shownTerminal(root, 't2', {}, ctx({ activeTerminal: null }))).toBeNull();
    expect(shownTerminal(root, 't1', {}, ctx({ terminals: new Map() }))).toBeNull();
  });
});

describe('noteFocusedTerminal', () => {
  it('note_ignores_non_agent_tiles', () => {
    expect(noteFocusedTerminal(empty, SPACE, null, 'core-a')).toBe(empty);
    expect(noteFocusedTerminal(empty, SPACE, shell, 'core-a')).toBe(empty);
    expect(noteFocusedTerminal(empty, SPACE, done, 'core-a')).toBe(empty);
    const noted = noteFocusedTerminal(empty, SPACE, claude, 'core-a');
    expect(noted).not.toBe(empty);
    expect(noted.get(ID)).toEqual({ terminal: claude.id, instance: 'core-a' });
    expect(noteFocusedTerminal(noted, SPACE, shell, 'core-a')).toBe(noted);
    expect(empty.size).toBe(0);
  });
});

describe('currentLastAgent', () => {
  it('returns_the_terminal_and_its_session_when_it_still_counts', () => {
    expect(currentLastAgent(recorded(), SPACE, liveHost())).toEqual({
      terminal: claude,
      session: { connectionNumber: '1', instance: 'core-a' },
    });
    expect(currentLastAgent(empty, SPACE, liveHost())).toBeNull();
  });

  it('revalidation_rejects_exited_unlisted_other_instance_or_not_live', () => {
    const exited = terminal('hc:t1', 'claude', 'claude', 'exited', agent('done'));
    const bare = terminal('hc:t1', 'claude', 'claude', 'running');
    expect(currentLastAgent(recorded(), SPACE, liveHost([exited, shell]))).toBeNull();
    expect(currentLastAgent(recorded(), SPACE, liveHost([bare, shell]))).toBeNull();
    expect(currentLastAgent(recorded(), SPACE, liveHost([shell]))).toBeNull();
    expect(currentLastAgent(recorded('core-b'), SPACE, liveHost())).toBeNull();
    expect(currentLastAgent(recorded(), SPACE, liveHost([claude], 'core-b'))).toBeNull();
    expect(currentLastAgent(recorded(), { ...SPACE, path: '/other' }, liveHost())).toBeNull();
    expect(currentLastAgent(new Map([[ID, { terminal: 'hc:zz' as TermId, instance: 'core-a' }]]), SPACE, liveHost())).toBeNull();
    const stale = { ...liveHost(), spacesLive: false };
    expect(currentLastAgent(recorded(), SPACE, stale)).toBeNull();
    const offline = host('mac', HOST_A as HostId, { kind: 'reconnecting', attempt: 1 }, liveHost().spaces, liveHost().backend);
    expect(currentLastAgent(recorded(), SPACE, offline)).toBeNull();
  });
});
