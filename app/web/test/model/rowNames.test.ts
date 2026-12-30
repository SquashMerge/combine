import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import { nameFault } from '../../src/model/rowNames';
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
