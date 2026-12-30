import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import { isListedAs, isOnlyCut, nameFault } from '../../src/model/rowNames';
import { isManagementWrite, parseManagementResult } from '../../src/model/spaceManagement';

describe('nameFault', () => {
  it('takes what the host takes, trimmed and counted in bytes', () => {
    for (const of of ['space', 'terminal'] as const) {
      for (const name of ['Build', '  Build ', 'a/b', '/ b', `  ${'é'.repeat(128)} `]) expect(nameFault(name, of), name).toBeNull();
      for (const name of ['é'.repeat(129), 'a\u0007b', 'a\tb']) expect(nameFault(name, of)).toContain('at most 256 bytes');
    }
  });

  it('refuses a space what `where` would read as another name', () => {
    for (const name of ['a / b', 'a /', ' /  / x', '', '  ']) {
      expect(nameFault(name, 'space'), name).not.toBeNull();
      expect(nameFault(name, 'terminal'), name).toBeNull();
    }
  });
});

describe('a listed name that was cut', () => {
  const cut = `${'x'.repeat(63)}…`;

  it('is not sent as it stands, with or without its mark, and is refused while the mark is in it', () => {
    for (const text of [cut, ` ${cut} `, 'x'.repeat(63)]) expect(isOnlyCut(text, cut)).toBe(true);
    for (const text of ['x'.repeat(62), `${cut}y`, 'Build']) expect(isOnlyCut(text, cut)).toBe(false);
    for (const of of ['space', 'terminal'] as const) {
      expect(nameFault(`${cut}y`, of, cut)).toContain('longer than is shown');
      expect(nameFault('x'.repeat(80), of, cut)).toBeNull();
      // A short name may have one of its own.
      expect(nameFault('later… y', of, 'later…')).toBeNull();
    }
    expect(isOnlyCut('later', 'later…')).toBe(false);
  });

  it('is known by the start of the whole one', () => {
    for (const [name, listed] of [['x'.repeat(200), cut], ['a  b\u202e c', 'a b c'], ['Build', 'Build']] as const) {
      expect(isListedAs(name, listed), name).toBe(true);
    }
    for (const [name, listed] of [[`y${'x'.repeat(99)}`, cut], ['later on', 'later…'], ['Build', 'Bui']] as const) {
      expect(isListedAs(name, listed), name).toBe(false);
    }
  });
});

describe('the answers to a rename', () => {
  const op = { type: 'rename', space: 'sp1', name: 'New' } as const;
  const space = { id: 'sp1', name: 'New', folder: '/gone' };

  it('are read for the space that was asked about', () => {
    expect(isManagementWrite(op)).toBe(true);
    for (const result of [
      { type: 'renamed', space }, { type: 'rename_incomplete', space, message: 'm' }, { type: 'commit_unknown', space, message: 'm' },
    ]) {
      expect(parseManagementResult(result, op)).toEqual(result);
      expect(() => parseManagementResult({ ...result, space: { ...space, id: 'sp2' } }, op)).toThrow();
      expect(() => parseManagementResult(result, { type: 'inspect_space', space: 'sp1' })).toThrow();
    }
    expect(() => parseManagementResult({ type: 'closed', space, ended_count: 0 }, op)).toThrow();
    expect(() => parseManagementResult({ type: 'renamed', space }, { type: 'close', space: 'sp1', offer: '1' as DecimalU64 })).toThrow();
  });
});
