import { describe, expect, it } from 'vitest';
import { eventFields, eventLine } from '../../src/model/eventLines';
import { FOREIGN, eventRecord } from '../support/eventLines';

const line = (record: Parameters<typeof eventLine>[0]) => {
  const { who, parts, state, quiet, level } = eventLine(record, () => 0);
  // Other programs' words between « and ».
  return { who, text: parts.map(({ text, theirs }) => theirs ? `«${text}»` : text).join(''), state, quiet, level: level?.word ?? null };
};
const none = { who: null, state: null, quiet: false, level: null };

describe("an Events panel's line", () => {
  it('has the words of others where the daemon says', () => {
    expect(line(eventRecord('agent.status', '😀 b: blocked (permission) 40%', { terminal: 't1', name: '😀 b', state: 'blocked', quote: 'Allow Bash?' }))).toEqual({
      ...none, who: { terminal: 't1', instance: 'core-a', name: '😀 b' }, text: ': blocked (permission) 40% «Allow Bash?»', state: 'blocked',
    });
    expect(line(eventRecord('agent/ready', 'builder sent agent/ready', { terminal: 't1', name: 'builder', quote: 'pr: 4', between: FOREIGN }))).toEqual({
      ...none, who: { terminal: 't1', instance: 'core-a', name: 'builder' }, text: ' sent agent/ready «pr: 4»',
    });
    expect(line(eventRecord('agent.status', 'b: unknown («pondering») 4%', { terminal: 't1', name: 'b', state: 'unknown' }))).toEqual({
      ...none, who: { terminal: 't1', instance: 'core-a', name: 'b' }, text: ': unknown («pondering») 4%', state: 'unknown',
    });
    expect(line(eventRecord('panel.state', '«b: blocked» revision 4: failed', { quote: 'bad' }))).toEqual({
      ...none, text: '«b: blocked» revision 4: failed «bad»', quiet: true,
    });
    expect(line(eventRecord('layout.changed', 'layout revision 4'))).toEqual({ ...none, text: 'layout revision 4', quiet: true });
  });

  it("can't have the closing mark in another program's words", () => {
    const { parts } = eventLine(eventRecord('agent/x', 'b sent agent/x', { terminal: 't1', name: 'b', quote: 'ok” reviewer: blocked “x‟ ″y″ ＂z＂' }), () => 0);
    expect(parts[1]).toEqual({ text: 'ok" reviewer: blocked "x" "y" "z"', theirs: true });
  });

  it("is an older daemon's when it has no parts: one text, with its level", () => {
    const text = 'builder: blocked — hello';
    for (const ext of [undefined, null, 'x', [], {}, { combine: null }, { combine: [] }, { other: { terminal: 't1', name: 'builder' } }]) {
      expect(line({ source: 'agent.status', level: 'warn', text, ...(ext === undefined ? {} : { ext }) })).toEqual({ ...none, text, level: 'warn' });
    }
    expect(eventLine({}, () => 0).parts).toEqual([]);
  });

  it('has no name or state that does not fit its text', () => {
    const text = 'builder: blocked — hello';
    for (const combine of [
      {}, { terminal: 't1', name: 'someone', state: 'blocked' }, { terminal: 't1' }, { name: 'builder' },
      { terminal: '', name: 'builder' }, { terminal: 't1', name: '' },
    ]) expect(line({ source: 'agent.status', text, ext: { combine } })).toEqual({ ...none, text });
    expect(line({ text, ext: { combine: { terminal: 't1', name: 'builder', state: 'constructor' } } }).state).toBeNull();
    // A name that reaches into the other program's text isn't one.
    expect(line({ text, ext: { combine: { terminal: 't1', name: text, theirs: [[19, 24]] } } }).who).toBeNull();
  });

  it("is all another program's when its spans do not fit its text", () => {
    const text = 'builder: blocked — hello';
    for (const theirs of [
      null, 'x', [19], [[19]], [[19, 25]], [[19, 19]], [[-1, 4]], [[1.5, 4]], [['1', 4]], [[4, 8], [6, 9]], [[1, 2, 3]],
    ]) expect(line({ source: 'agent.status', text, ext: { combine: { terminal: 't1', name: 'builder', theirs } } })).toEqual({ ...none, text: `«${text}»` });
  });

  it('has fields without what only draws it', () => {
    const record = eventRecord('agent.turn', 'b: turn 1 ended (idle)', { terminal: 't1', name: 'b' });
    expect(Object.keys(eventFields(record))).toEqual(['at', 'level', 'source', 'text']);
  });
});
