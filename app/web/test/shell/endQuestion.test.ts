import { describe, expect, it } from 'vitest';
import type { HostView } from '../../src/model/hosts';
import type { DecimalU64, TermId } from '../../src/model/ids';
import { endQuestionStillMatches, listedTerminal } from '../../src/shell/endQuestion';
import { HOST_A, HOST_B, host, snapshot, space, terminal } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const key = { hostId: HOST_A, path: '/src/alpha' };
const SESSION = { connectionNumber: '1' as DecimalU64, instance: 'core-a' };
const question = { space: key, terminal: 't1' as TermId, name: 'first', session: SESSION };

function listing(
  state: Parameters<typeof terminal>[3],
  connection = connected as never,
  change: Partial<HostView> = {},
) {
  const base = host(
    'mac',
    HOST_A,
    connection,
    [space(HOST_A, '/src/alpha', [terminal('t1', 'first', 'sh', state)])],
    { id: 'herdr-core', instance: 'core-a' },
  );
  return snapshot([{ ...base, ...change }]);
}

describe('listedTerminal', () => {
  it('finds a terminal of a connected host in its space, with the session of its live list', () => {
    const listed = listedTerminal(listing('running'), key, 't1' as TermId);
    expect(listed?.terminal.name).toBe('first');
    expect(listed?.session).toEqual(SESSION);
  });

  it('finds nothing without a snapshot, for another terminal, space or host, or while disconnected', () => {
    expect(listedTerminal(null, key, 't1' as TermId)).toBeNull();
    expect(listedTerminal(listing('running'), key, 't2' as TermId)).toBeNull();
    expect(listedTerminal(listing('running'), { ...key, path: '/src/zed' }, 't1' as TermId)).toBeNull();
    expect(listedTerminal(listing('running'), { ...key, hostId: HOST_B }, 't1' as TermId)).toBeNull();
    expect(
      listedTerminal(listing('running', { kind: 'reconnecting', attempt: 1 } as never), key, 't1' as TermId),
    ).toBeNull();
  });

  it('finds nothing in a list kept from the last connection, or before any backend is known', () => {
    const c = connected as never;
    expect(listedTerminal(listing('running', c, { spacesLive: false }), key, 't1' as TermId)).toBeNull();
    expect(listedTerminal(listing('running', c, { backend: null }), key, 't1' as TermId)).toBeNull();
  });
});

describe('endQuestionStillMatches', () => {
  it('holds while the terminal is listed and running by the same session', () => {
    expect(endQuestionStillMatches(listing('running'), question)).toBe(true);
  });

  it('is false once the terminal stops running, leaves the list or the host drops', () => {
    expect(endQuestionStillMatches(listing('exited'), question)).toBe(false);
    expect(endQuestionStillMatches(listing('idle'), question)).toBe(false);
    expect(
      endQuestionStillMatches(snapshot([host('mac', HOST_A, connected, [space(HOST_A, '/src/alpha')])]), question),
    ).toBe(false);
    expect(
      endQuestionStillMatches(listing('running', { kind: 'reconnecting', attempt: 1 } as never), question),
    ).toBe(false);
    expect(endQuestionStillMatches(null, question)).toBe(false);
  });

  it('is false once the list is another connection’s or another backend instance’s, or not live', () => {
    const c = connected as never;
    expect(endQuestionStillMatches(listing('running', c, { connectionNumber: '2' as DecimalU64 }), question)).toBe(
      false,
    );
    expect(
      endQuestionStillMatches(listing('running', c, { backend: { id: 'herdr-core', instance: 'core-b' } }), question),
    ).toBe(false);
    expect(endQuestionStillMatches(listing('running', c, { spacesLive: false }), question)).toBe(false);
  });
});
