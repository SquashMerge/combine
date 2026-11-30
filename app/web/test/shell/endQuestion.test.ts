import { describe, expect, it } from 'vitest';
import type { TermId } from '../../src/model/ids';
import { endQuestionStillMatches, listedTerminal } from '../../src/shell/endQuestion';
import { HOST_A, HOST_B, host, snapshot, space, terminal } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const key = { hostId: HOST_A, path: '/src/alpha' };
const question = { space: key, terminal: 't1' as TermId, name: 'first' };

function listing(state: Parameters<typeof terminal>[3], connection = connected as never) {
  return snapshot([
    host('mac', HOST_A, connection, [space(HOST_A, '/src/alpha', [terminal('t1', 'first', 'sh', state)])]),
  ]);
}

describe('listedTerminal', () => {
  it('finds a terminal of a connected host in its space', () => {
    expect(listedTerminal(listing('running'), key, 't1' as TermId)?.name).toBe('first');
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
});

describe('endQuestionStillMatches', () => {
  it('holds while the terminal is listed and running', () => {
    expect(endQuestionStillMatches(listing('running'), question)).toBe(true);
  });

  it('is false once the terminal stops running, leaves the list or the host drops', () => {
    expect(endQuestionStillMatches(listing('exited'), question)).toBe(false);
    expect(endQuestionStillMatches(listing('idle'), question)).toBe(false);
    expect(endQuestionStillMatches(snapshot([host('mac', HOST_A, connected, [space(HOST_A, '/src/alpha')])]), question)).toBe(false);
    expect(
      endQuestionStillMatches(listing('running', { kind: 'reconnecting', attempt: 1 } as never), question),
    ).toBe(false);
    expect(endQuestionStillMatches(null, question)).toBe(false);
  });
});
