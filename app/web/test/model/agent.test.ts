import { describe, expect, it } from 'vitest';
import {
  NOTICES_SHOWN,
  NO_BASELINE,
  NO_SEEN,
  type Seen,
  addNotices,
  agentBadge,
  attentionParts,
  blockedTerminals,
  hostAttention,
  keepLiveNotices,
  markSeen,
  observeAgents,
  pruneSeen,
  seenTurn,
  spaceAttention,
  terminalKey,
} from '../../src/model/agent';
import type { AgentState, HostView, HostsSnapshot } from '../../src/model/hosts';
import type { DecimalU64, TermId } from '../../src/model/ids';
import { agentStateShape } from '../../src/panels/StateGlyph';
import { HOST_A, HOST_B, agent, host, snapshot, space, terminal } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const dropped = { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1000 } as const;
const PATH = '/src/alpha';
const nobody = () => false;

function mac(states: Record<string, AgentState | null>, number = '1', extra: Partial<HostView> = {}): HostsSnapshot {
  const terminals = Object.entries(states).map(([id, state]) =>
    terminal(id, `name-${id}`, id, 'running', state === null ? null : agent(state, { kind: state === 'blocked' ? 'permission' : null })),
  );
  return snapshot([
    { ...host('mac', HOST_A, connected, [space(HOST_A, PATH, terminals)]), connectionNumber: number as DecimalU64, ...extra },
  ]);
}

const keyOf = (id: string) => terminalKey(HOST_A, id as TermId);

describe('agentBadge', () => {
  it('no status has no badge', () => {
    expect(agentBadge(null, undefined)).toBeNull();
  });

  it("each state's word, glyph state and attention", () => {
    const rows = [
      ['idle', 'idle', 'ring', false],
      ['working', 'working', 'half-ring', false],
      ['done', 'done', 'check', true],
      ['blocked', 'blocked', 'bang', true],
      ['error', 'error', 'cross', true],
      ['unknown', 'unknown', 'dashed-ring', false],
    ] as const;
    for (const [state, text, shape, attention] of rows) {
      const badge = agentBadge(agent(state), undefined);
      expect(badge?.text, state).toBe(text);
      expect(badge?.attention, state).toBe(attention);
      expect(agentStateShape(state, attention), state).toBe(shape);
    }
  });

  it('shows the kind when blocked and the program’s word for unknown', () => {
    expect(agentBadge(agent('blocked', { kind: 'question' }), undefined)?.text).toBe('blocked (question)');
    expect(agentBadge(agent('unknown', { word: 'thinking' }), undefined)?.text).toBe('thinking');
    expect(agentBadge(agent('unknown'), undefined)?.text).toBe('unknown');
  });

  it('builds the tooltip from progress and msg', () => {
    expect(agentBadge(agent('working', { progress: 40, msg: 'Building' }), undefined)?.tooltip).toBe('40% · Building');
    expect(agentBadge(agent('working', { progress: 0 }), undefined)?.tooltip).toBe('0%');
    expect(agentBadge(agent('working', { msg: 'Building' }), undefined)?.tooltip).toBe('Building');
    expect(agentBadge(agent('working'), undefined)?.tooltip).toBeNull();
  });

  it('done is marked until viewed and again at a new turn', () => {
    const done = (turn: string) => agent('done', { turn: turn as DecimalU64 });
    const snap = (turn: string) => snapshot([host('mac', HOST_A, connected, [space(HOST_A, PATH, [terminal('t1', 'n', 'n', 'running', done(turn))])])]);
    const key = keyOf('t1');
    let seen = NO_SEEN;
    expect(agentBadge(done('3'), seenTurn(seen, key))?.attention).toBe(true);
    seen = markSeen(seen, snap('3'), key);
    expect(agentBadge(done('3'), seenTurn(seen, key))?.attention).toBe(false);
    expect(agentStateShape('done', false)).toBeNull();
    expect(agentBadge(done('4'), seenTurn(seen, key))?.attention).toBe(true);
    expect(pruneSeen(seen, snap('4')).size).toBe(0);
    expect(pruneSeen(seen, snap('3'))).toBe(seen);
    expect(pruneSeen(seen, mac({ t1: 'working' })).size).toBe(0);
    expect(pruneSeen(seen, mac({})).size).toBe(0);
  });

  it('keeps a seen mark while its host is reconnecting, and drops it at a new turn after', () => {
    const done = (turn: string) => agent('done', { turn: turn as DecimalU64 });
    const at = (connection: HostView['connection'], spacesLive: boolean, number: string, turn: string) =>
      snapshot([
        {
          ...host('mac', HOST_A, connection, [space(HOST_A, PATH, [terminal('t1', 'n', 'n', 'running', done(turn))])]),
          spacesLive,
          connectionNumber: number as DecimalU64,
        },
      ]);
    const key = keyOf('t1');
    const seen = markSeen(NO_SEEN, at(connected, true, '1', '3'), key);
    expect(seenTurn(seen, key)).toBe('3');
    // Dropped: the host keeps its old spaces but isn't live.
    const whileDown = pruneSeen(seen, at(dropped, false, '1', '3'));
    expect(whileDown).toBe(seen);
    // Connected again, before the first list of the new connection.
    expect(pruneSeen(whileDown, at(connected, false, '2', '3'))).toBe(seen);
    // The first list: same terminal, same turn, still seen.
    const back = pruneSeen(whileDown, at(connected, true, '2', '3'));
    expect(back).toBe(seen);
    expect(agentBadge(done('3'), seenTurn(back, key))?.attention).toBe(false);
    // A new turn after the reconnect is a new done.
    expect(pruneSeen(back, at(connected, true, '2', '4')).size).toBe(0);
  });

  it('a reconnect to the same core keeps the mark, and one to a replacement core drops it', () => {
    const done = agent('done', { turn: '1' as DecimalU64 });
    const at = (
      connection: HostView['connection'],
      spacesLive: boolean,
      number: string,
      instance: string,
      path: string,
    ) =>
      snapshot([
        {
          ...host('mac', HOST_A, connection, [space(HOST_A, path, [terminal('t1', 'n', 'n', 'running', done)])]),
          spacesLive,
          connectionNumber: number as DecimalU64,
          backend: { id: 'herdr-core', instance },
        },
      ]);
    const key = keyOf('t1');
    const seen = markSeen(NO_SEEN, at(connected, true, '1', 'core-a', PATH), key);
    const away = pruneSeen(
      pruneSeen(pruneSeen(seen, at(dropped, false, '1', 'core-a', PATH)), at({ kind: 'reconnecting', attempt: 1 }, false, '1', 'core-a', PATH)),
      at(connected, false, '2', 'core-a', PATH),
    );
    expect(away).toBe(seen);

    // The same core again: the same terminal ID and turn stay viewed.
    expect(pruneSeen(away, at(connected, true, '2', 'core-a', PATH))).toBe(seen);

    // A replacement core reuses the ID and turn in another space: a new done, not the viewed one.
    const replaced = at(connected, true, '2', 'core-b', '/src/beta');
    const pruned = pruneSeen(away, replaced);
    expect(pruned.size).toBe(0);
    const beta = replaced.hosts[0]?.spaces[0];
    expect(beta).toBeDefined();
    expect(spaceAttention(beta!, pruned, HOST_A).done).toBe(1);
  });

  it('drops the marks of a host that is no longer configured', () => {
    const key = keyOf('t1');
    const seen = markSeen(NO_SEEN, mac({ t1: 'done' }), key);
    expect(seen.size).toBe(1);
    expect(pruneSeen(seen, snapshot([])).size).toBe(0);
  });

  it('marks only a done terminal', () => {
    expect(markSeen(NO_SEEN, mac({ t1: 'blocked' }), keyOf('t1'))).toBe(NO_SEEN);
    expect(markSeen(NO_SEEN, mac({ t1: 'done' }), keyOf('nope'))).toBe(NO_SEEN);
  });
});

describe('observeAgents', () => {
  it('the first live snapshot of a host fires for each agent already blocked or error, and sets the baseline', () => {
    const result = observeAgents(NO_BASELINE, mac({ t1: 'blocked', t2: 'idle', t3: 'error', t4: null }), nobody);
    expect(result.fired.map((n) => [n.terminalId, n.state, n.kind, n.connection])).toEqual([
      ['t1', 'blocked', 'permission', '1'],
      ['t3', 'error', null, '1'],
    ]);
    expect(result.baseline.get(HOST_A)?.states.get('t1' as TermId)).toBe('blocked');
    expect(observeAgents(result.baseline, mac({ t1: 'blocked', t2: 'idle', t3: 'error', t4: null }), nobody).fired).toEqual([]);
  });

  it('a transition into blocked or error fires once', () => {
    const base = observeAgents(NO_BASELINE, mac({ t1: 'working', t2: 'idle' }), nobody).baseline;
    const first = observeAgents(base, mac({ t1: 'blocked', t2: 'error' }), nobody);
    expect(first.fired.map((n) => [n.terminalId, n.state, n.kind, n.name, n.hostName])).toEqual([
      ['t1', 'blocked', 'permission', 'name-t1', 'mac'],
      ['t2', 'error', null, 'name-t2', 'mac'],
    ]);
    const again = observeAgents(first.baseline, mac({ t1: 'blocked', t2: 'error' }), nobody);
    expect(again.fired).toEqual([]);
  });

  it('blocked to error fires again', () => {
    const base = observeAgents(NO_BASELINE, mac({ t1: 'blocked' }), nobody).baseline;
    expect(observeAgents(base, mac({ t1: 'error' }), nobody).fired.map((n) => n.state)).toEqual(['error']);
  });

  it('a new terminal that appears blocked fires', () => {
    const base = observeAgents(NO_BASELINE, mac({ t1: 'idle' }), nobody).baseline;
    expect(observeAgents(base, mac({ t1: 'idle', t2: 'blocked' }), nobody).fired.map((n) => n.terminalId)).toEqual(['t2']);
  });

  it('a new connection compares with the last snapshot of the old one', () => {
    const base = observeAgents(NO_BASELINE, mac({ t1: 'working', t2: 'blocked' }, '1'), nobody).baseline;
    const next = observeAgents(base, mac({ t1: 'blocked', t2: 'blocked' }, '2'), nobody);
    // t1 turned blocked while the host was away; t2 stayed blocked and isn't announced again.
    expect(next.fired.map((n) => [n.terminalId, n.connection])).toEqual([['t1', '2']]);
    expect(observeAgents(next.baseline, mac({ t1: 'blocked', t2: 'blocked' }, '2'), nobody).fired).toEqual([]);
    expect(observeAgents(next.baseline, mac({ t1: 'error', t2: 'blocked' }, '2'), nobody).fired).toHaveLength(1);
  });

  it('a host keeps its baseline while it is disconnected, so a reconnect announces only changes', () => {
    const base = observeAgents(NO_BASELINE, mac({ t1: 'blocked', t2: 'working' }, '1'), nobody).baseline;
    const away = snapshot([
      host('mac', HOST_A, dropped, [space(HOST_A, PATH, [terminal('t1', 'n', 'n', 'running', agent('blocked'))])]),
    ]);
    const during = observeAgents(base, away, nobody);
    expect(during.fired).toEqual([]);
    expect(during.baseline.get(HOST_A)).toBe(base.get(HOST_A));
    const back = observeAgents(during.baseline, mac({ t1: 'blocked', t2: 'blocked' }, '2'), nobody);
    expect(back.fired.map((n) => n.terminalId)).toEqual(['t2']);
  });

  it('a connected host without its list is not live: it fires nothing and keeps its baseline', () => {
    const waiting = mac({ t1: 'blocked' }, '1', { spacesLive: false });
    const result = observeAgents(NO_BASELINE, waiting, nobody);
    expect(result.fired).toEqual([]);
    expect(result.baseline.size).toBe(0);
    const base = observeAgents(NO_BASELINE, mac({ t1: 'working' }), nobody).baseline;
    const kept = observeAgents(base, waiting, nobody);
    expect(kept.fired).toEqual([]);
    expect(kept.baseline.get(HOST_A)).toBe(base.get(HOST_A));
  });

  it('a host that is no longer configured drops its baseline', () => {
    const base = observeAgents(NO_BASELINE, mac({ t1: 'blocked' }), nobody).baseline;
    expect(observeAgents(base, snapshot([]), nobody).baseline.size).toBe(0);
  });

  it('a replacement backend counts as a first snapshot, since its terminal IDs are new', () => {
    const on = (instance: string, state: AgentState) =>
      mac({ t1: state }, '1', { backend: { id: 'herdr-core', instance } });
    const base = observeAgents(NO_BASELINE, on('core-a', 'blocked'), nobody).baseline;
    expect(observeAgents(base, on('core-a', 'blocked'), nobody).fired).toEqual([]);
    expect(observeAgents(base, on('core-b', 'blocked'), nobody).fired.map((n) => n.terminalId)).toEqual(['t1']);
  });

  it('the skipped terminal fires nothing', () => {
    const base = observeAgents(NO_BASELINE, mac({ t1: 'working', t2: 'working' }), nobody).baseline;
    const result = observeAgents(base, mac({ t1: 'blocked', t2: 'blocked' }), (key) => key === keyOf('t1'));
    expect(result.fired.map((n) => n.terminalId)).toEqual(['t2']);
    expect(result.baseline.get(HOST_A)?.states.get('t1' as TermId)).toBe('blocked');
  });

  it('unknown, idle, working and done never fire', () => {
    const base = observeAgents(NO_BASELINE, mac({ t1: null }), nobody).baseline;
    for (const state of ['unknown', 'idle', 'working', 'done'] as const) {
      expect(observeAgents(base, mac({ t1: state }), nobody).fired, state).toEqual([]);
    }
  });
});

describe('notices', () => {
  function fire(ids: string[]) {
    const base = observeAgents(NO_BASELINE, mac(Object.fromEntries(ids.map((id) => [id, 'working' as const]))), nobody).baseline;
    return observeAgents(base, mac(Object.fromEntries(ids.map((id) => [id, 'blocked' as const]))), nobody).fired;
  }

  it('stack newest first, one per terminal, and none is dropped past the shown 3', () => {
    let notices = addNotices([], fire(['t1']));
    notices = addNotices(notices, fire(['t2']));
    expect(notices.map((n) => n.terminalId)).toEqual(['t2', 't1']);
    notices = addNotices(notices, fire(['t1']));
    expect(notices.map((n) => n.terminalId)).toEqual(['t1', 't2']);
    notices = addNotices(notices, fire(['t3', 't4']));
    expect(notices.length).toBeGreaterThan(NOTICES_SHOWN);
    expect(notices.map((n) => n.terminalId)).toEqual(['t4', 't3', 't1', 't2']);
  });

  it('a notice past the shown 3 still leaves when its terminal leaves the state', () => {
    let notices = addNotices([], fire(['t1']));
    notices = addNotices(notices, fire(['t2', 't3', 't4']));
    expect(notices.map((n) => n.terminalId)).toEqual(['t4', 't3', 't2', 't1']);
    const kept = keepLiveNotices(notices, mac({ t1: 'working', t2: 'blocked', t3: 'blocked', t4: 'blocked' }));
    expect(kept.map((n) => n.terminalId)).toEqual(['t4', 't3', 't2']);
  });

  it('a notice leaves when its terminal leaves the state, is gone, or its host isn’t live', () => {
    const notices = fire(['t1']);
    expect(keepLiveNotices(notices, mac({ t1: 'blocked' }))).toHaveLength(1);
    expect(keepLiveNotices(notices, mac({ t1: 'working' }))).toEqual([]);
    expect(keepLiveNotices(notices, mac({ t1: 'error' }))).toEqual([]);
    expect(keepLiveNotices(notices, mac({}))).toEqual([]);
    expect(keepLiveNotices(notices, mac({ t1: 'blocked' }, '1', { spacesLive: false }))).toEqual([]);
    expect(keepLiveNotices(notices, snapshot([]))).toEqual([]);
  });

  it('a notice leaves when its host starts a new connection', () => {
    const notices = fire(['t1']);
    expect(keepLiveNotices(notices, mac({ t1: 'blocked' }, '2'))).toEqual([]);
  });
});

describe('space counts', () => {
  it('count blocked, error and unviewed done, in that order', () => {
    const snap = mac({ t1: 'blocked', t2: 'blocked', t3: 'error', t4: 'done', t5: 'done', t6: 'working', t7: 'unknown', t8: null });
    const view = snap.hosts[0]?.spaces[0];
    if (view === undefined) throw new Error('no space');
    const seen = markSeen(NO_SEEN, snap, keyOf('t4'));
    const counts = spaceAttention(view, seen, HOST_A);
    expect(counts).toEqual({ blocked: 2, error: 1, done: 1 });
    expect(attentionParts(counts)).toEqual([
      { state: 'blocked', text: '2 blocked' },
      { state: 'error', text: '1 error' },
      { state: 'done', text: '1 done' },
    ]);
    expect(attentionParts({ blocked: 0, error: 2, done: 0 })).toEqual([{ state: 'error', text: '2 errors' }]);
    expect(attentionParts({ blocked: 0, error: 0, done: 0 })).toEqual([]);
  });

  it('blockedTerminals lists blocked terminals of live hosts only', () => {
    const snap = snapshot([
      host('mac', HOST_A, connected, [space(HOST_A, PATH, [terminal('t1', 'a', 'a', 'running', agent('blocked', { kind: 'auth' })), terminal('t2', 'b', 'b', 'running', agent('error'))])]),
      host('mini', HOST_B, dropped, [space(HOST_B, '/x', [terminal('t3', 'c', 'c', 'running', agent('blocked'))])]),
    ]);
    expect(blockedTerminals(snap).map((b) => [b.host.name, b.terminal.id, b.kind])).toEqual([['mac', 't1', 'auth']]);
  });

  it('hostAttention sums what the host’s space rows count', () => {
    const turn = '3' as DecimalU64;
    const spaces = [
      space(HOST_A, PATH, [
        terminal('t1', 'a', 'a', 'running', agent('blocked')),
        terminal('t2', 'b', 'b', 'running', agent('done', { turn })),
        terminal('t3', 'c', 'c', 'running', agent('done', { turn })),
      ]),
      space(HOST_A, '/src/beta', [
        terminal('t4', 'd', 'd', 'running', agent('blocked')),
        terminal('t5', 'e', 'e', 'running', agent('error')),
        terminal('t6', 'f', 'f', 'running', agent('working')),
        terminal('t7', 'g', 'g', 'running'),
      ]),
    ];
    // t3's done was viewed, so it counts in neither its row nor the host.
    const seen: Seen = new Map([[terminalKey(HOST_A, 't3' as TermId), { turn, instance: null }]]);
    expect(hostAttention(spaces, seen, HOST_A)).toEqual({ blocked: 2, error: 1, done: 1 });
    expect(hostAttention([], NO_SEEN, HOST_A)).toEqual({ blocked: 0, error: 0, done: 0 });
  });
});
