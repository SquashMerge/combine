import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { isConnected, isLive, parseHostsSnapshot } from '../../src/model/hosts';
import { ModelError } from '../../src/model/ids';

const fixture: unknown = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'hosts-snapshot.json'), 'utf8'),
);

function clone(): any {
  return JSON.parse(JSON.stringify(fixture));
}

describe('parseHostsSnapshot', () => {
  it('parses the shared fixture losslessly', () => {
    expect(JSON.parse(JSON.stringify(parseHostsSnapshot(fixture)))).toEqual(fixture);
  });

  it('ignores unknown fields', () => {
    const json = clone();
    json.extra = 1;
    json.hosts[0].extra = 2;
    json.hosts[0].connection.extra = 3;
    expect(parseHostsSnapshot(json)).toEqual(parseHostsSnapshot(fixture));
  });

  it('reads that a host is this Mac, was removed, or has another version', () => {
    const json = clone();
    json.hosts[1].connection = { kind: 'removed' };
    json.hosts[2].combine = 'newer';
    const hosts = parseHostsSnapshot(json).hosts;
    expect(hosts.map(({ thisMac }) => thisMac)).toEqual([true, undefined, undefined, undefined, undefined]);
    expect(hosts[1]?.connection).toEqual({ kind: 'removed' });
    expect(hosts.map(({ combine }) => combine)).toEqual([undefined, undefined, 'newer', undefined, undefined]);
  });

  it('reads the backend, null before the host has named one', () => {
    expect(parseHostsSnapshot(fixture).hosts[0]?.backend).toEqual({
      id: 'herdr-core',
      instance: '4bcff4a58f4d97d505396e5a43a807e6',
      version: '0.9.4',
      daemonVersion: '0.3.0',
    });
    expect(parseHostsSnapshot(fixture).hosts[1]?.backend).toBeNull();
  });

  it('accepts a backend with no instance', () => {
    const json = clone();
    Object.assign(json.hosts[0].backend, { instance: null, version: null, daemonVersion: null });
    expect(parseHostsSnapshot(json).hosts[0]?.backend).toEqual({
      id: 'herdr-core', instance: null, version: null, daemonVersion: null,
    });
  });

  it('reports which hosts are connected', () => {
    expect(parseHostsSnapshot(fixture).hosts.map(isConnected)).toEqual([
      true,
      false,
      false,
      false,
      false,
    ]);
  });

  it.each([
    ['numeric revision', (j: any) => (j.revision = 1)],
    ['missing config', (j: any) => delete j.config],
    ['unknown age of Combine', (j: any) => (j.hosts[0].combine = 'odd')],
    ['unknown connection kind', (j: any) => (j.hosts[0].connection.kind = 'asleep')],
    ['non-integer retryInMs', (j: any) => (j.hosts[1].connection.retryInMs = 1.5)],
    ['missing detail', (j: any) => delete j.hosts[1].connection.detail],
    ['unknown terminal state', (j: any) => (j.hosts[0].spaces[0].terminals[0].state = 'busy')],
    ['empty terminal id', (j: any) => (j.hosts[0].spaces[0].terminals[0].id = '')],
    ['uppercase host id', (j: any) => (j.hosts[0].hostId = j.hosts[0].hostId.toUpperCase())],
    [
      'spaces without a host id',
      (j: any) => (j.hosts[2].spaces = [j.hosts[1].spaces[0]]),
    ],
    [
      'space keyed by another host',
      (j: any) => (j.hosts[0].spaces[0].key.hostId = j.hosts[1].hostId),
    ],
    ['missing backend', (j: any) => delete j.hosts[0].backend],
    ['missing backend on a host with none yet', (j: any) => delete j.hosts[1].backend],
    ['non-object backend', (j: any) => (j.hosts[0].backend = 'herdr-core')],
    ['backend without an instance', (j: any) => delete j.hosts[0].backend.instance],
    ['backend without an id', (j: any) => delete j.hosts[0].backend.id],
    ['non-string backend instance', (j: any) => (j.hosts[0].backend.instance = 7)],
    ['non-u32 retryInMs', (j: any) => (j.hosts[1].connection.retryInMs = 4294967296)],
    ['negative attempt', (j: any) => (j.hosts[3].connection.attempt = -1)],
    ['missing agent', (j: any) => delete j.hosts[0].spaces[0].terminals[0].agent],
    ['agent without its msg', (j: any) => delete j.hosts[0].spaces[0].terminals[0].agent.msg],
    ['agent without its turn', (j: any) => delete j.hosts[0].spaces[0].terminals[0].agent.turn],
    ['agent without its kind', (j: any) => delete j.hosts[0].spaces[0].terminals[0].agent.kind],
    ['a numeric agent turn', (j: any) => (j.hosts[0].spaces[0].terminals[0].agent.turn = 3)],
    ['a bad agent state', (j: any) => (j.hosts[0].spaces[0].terminals[0].agent.state = 'busy')],
    ['a bad agent kind', (j: any) => (j.hosts[0].spaces[0].terminals[0].agent.kind = 'rude')],
    ['progress 101', (j: any) => (j.hosts[0].spaces[0].terminals[0].agent.progress = 101)],
    ['fractional progress', (j: any) => (j.hosts[0].spaces[0].terminals[0].agent.progress = 1.5)],
    ['missing subscribed', (j: any) => delete j.hosts[0].spaces[0].terminals[0].subscribed],
    [
      'an unknown subscription delivery',
      (j: any) => (j.hosts[0].spaces[0].terminals[0].subscribed = 'push'),
    ],
    ['a boolean subscribed', (j: any) => (j.hosts[0].spaces[0].terminals[0].subscribed = true)],
    ['missing promptRefusal', (j: any) => delete j.hosts[0].spaces[0].terminals[0].promptRefusal],
    ['a numeric promptRefusal', (j: any) => (j.hosts[0].spaces[0].terminals[0].promptRefusal = 1)],
    ['missing sessions', (j: any) => delete j.hosts[0].spaces[0].sessions],
    ['a session without its id', (j: any) => delete j.hosts[1].spaces[0].sessions[0].id],
    ['a session without its title', (j: any) => delete j.hosts[1].spaces[0].sessions[0].title],
    ['missing spacesLive', (j: any) => delete j.hosts[0].spacesLive],
    ['non-boolean spacesLive', (j: any) => (j.hosts[0].spacesLive = 'yes')],
    ['missing connectionNumber', (j: any) => delete j.hosts[0].connectionNumber],
    ['numeric connectionNumber', (j: any) => (j.hosts[0].connectionNumber = 1)],
  ])('rejects %s', (_name, mutate) => {
    const json = clone();
    mutate(json);
    expect(() => parseHostsSnapshot(json)).toThrow(ModelError);
  });

  it('names the id field that failed', () => {
    const term = clone();
    term.hosts[0].spaces[0].terminals[0].id = '';
    expect(() => parseHostsSnapshot(term)).toThrow(
      'snapshot.hosts[0].spaces[0].terminals[0].id must be a non-empty string: ""',
    );
    const host = clone();
    host.hosts[0].hostId = 'MINI';
    expect(() => parseHostsSnapshot(host)).toThrow(
      'snapshot.hosts[0].hostId must be a lowercase UUID: "MINI"',
    );
    const key = clone();
    key.hosts[0].spaces[0].key.hostId = 7;
    expect(() => parseHostsSnapshot(key)).toThrow(
      'snapshot.hosts[0].spaces[0].key.hostId must be a lowercase UUID: 7',
    );
  });

  it('reads the agent, spacesLive and connectionNumber', () => {
    const [mac, mini] = parseHostsSnapshot(fixture).hosts;
    expect(mac?.spaces[0]?.terminals[0]?.agent).toEqual({
      state: 'blocked',
      word: null,
      kind: 'permission',
      progress: 40,
      msg: 'Allow Bash?', app: 'claude-code',
      turn: '3',
    });
    expect(mac?.spaces[0]?.terminals[1]?.agent).toBeNull();
    expect([mac?.spacesLive, mac?.connectionNumber]).toEqual([true, '1']);
    expect([mini?.spacesLive, mini?.connectionNumber]).toEqual([false, '0']);
    expect(parseHostsSnapshot(fixture).hosts.map(isLive)).toEqual([true, false, false, false, false]);
  });

  it('reads the subscription delivery', () => {
    const [mac] = parseHostsSnapshot(fixture).hosts;
    expect(mac?.spaces[0]?.terminals.map((t) => t.subscribed)).toEqual(['prompt', null]);
    const json = clone();
    json.hosts[0].spaces[0].terminals[1].subscribed = 'stream';
    expect(parseHostsSnapshot(json).hosts[0]?.spaces[0]?.terminals[1]?.subscribed).toBe('stream');
    json.hosts[0].spaces[0].terminals[1].subscribed = 'push';
    expect(() => parseHostsSnapshot(json)).toThrow(
      'snapshot.hosts[0].spaces[0].terminals[1].subscribed must be null, "prompt", "stream" or "inbox"',
    );
  });

  it('reads an inbox delivery, a prompt refusal and the sessions', () => {
    const json = clone();
    json.hosts[0].spaces[0].terminals[0].subscribed = 'inbox';
    json.hosts[0].spaces[0].terminals[0].promptRefusal = 'why not';
    const [mac, mini] = parseHostsSnapshot(json).hosts;
    expect(mac?.spaces[0]?.terminals[0]).toMatchObject({ subscribed: 'inbox', promptRefusal: 'why not' });
    expect(mac?.spaces[0]?.sessions).toEqual([]);
    expect(mini?.spaces[0]?.sessions).toEqual([
      { id: 's12', agent: 'OpenCode', title: 'Fix the build' },
      { id: 's13', agent: 'OpenCode', title: null },
    ]);
  });

  it("reads each space's name, which is required", () => {
    const [mac, mini] = parseHostsSnapshot(fixture).hosts;
    expect([mac?.spaces[0]?.name, mini?.spaces[0]?.name]).toEqual(['trellis app', 'mimir']);
    const missing = clone();
    delete missing.hosts[0].spaces[0].name;
    expect(() => parseHostsSnapshot(missing)).toThrow(/snapshot\.hosts\[0\]\.spaces\[0\]\.name/);
    const wrong = clone();
    wrong.hosts[0].spaces[0].name = 7;
    expect(() => parseHostsSnapshot(wrong)).toThrow(/snapshot\.hosts\[0\]\.spaces\[0\]\.name/);
  });

  it('a bad agent state is refused without quoting it', () => {
    const json = clone();
    json.hosts[0].spaces[0].terminals[0].agent.state = '<img src=x onerror=alert(1)>';
    let message = '';
    try {
      parseHostsSnapshot(json);
    } catch (cause) {
      message = (cause as Error).message;
    }
    expect(message).toBe('snapshot.hosts[0].spaces[0].terminals[0].agent.state is not a known agent state');
    json.hosts[0].spaces[0].terminals[0].agent.state = 'blocked';
    json.hosts[0].spaces[0].terminals[0].agent.kind = '<b>x</b>';
    expect(() => parseHostsSnapshot(json)).toThrow(/agent\.kind is not a known agent kind$/);
  });

  it('rejects two hosts sharing a host id', () => {
    const json = clone();
    json.hosts[3].hostId = json.hosts[0].hostId;
    expect(() => parseHostsSnapshot(json)).toThrow(/two hosts share/);
  });

  it('rejects non-objects', () => {
    expect(() => parseHostsSnapshot(null)).toThrow(ModelError);
    expect(() => parseHostsSnapshot([])).toThrow(ModelError);
  });
});
