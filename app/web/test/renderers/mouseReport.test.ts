import { describe, expect, it } from 'vitest';
import { isSgrMotionReport, isX10MotionReport } from '../../src/renderers/terminal/mouseReport';

/** An X10 report: CSI M, then the button code, column and row (1-based), each plus 32. */
function x10(code: number, col: number, row: number): string {
  return `\x1b[M${String.fromCharCode(code + 32, col + 32, row + 32)}`;
}

describe('isSgrMotionReport and isX10MotionReport', () => {
  it('SGR: a move with no button, or with one held, is motion', () => {
    expect(isSgrMotionReport('\x1b[<35;5;3M')).toBe(true);
    expect(isSgrMotionReport('\x1b[<32;5;3M')).toBe(true);
    expect(isSgrMotionReport('\x1b[<33;5;3M')).toBe(true);
    expect(isSgrMotionReport('\x1b[<34;5;3M')).toBe(true);
    // With shift, alt and ctrl (4, 8, 16).
    expect(isSgrMotionReport('\x1b[<63;5;3M')).toBe(true);
    // SGR pixels has the same shape.
    expect(isSgrMotionReport('\x1b[<35;640;480M')).toBe(true);
  });

  it('SGR: presses, releases and wheel steps are not motion', () => {
    for (const report of [
      '\x1b[<0;5;3M',
      '\x1b[<0;5;3m',
      '\x1b[<2;5;3M',
      '\x1b[<16;5;3M',
      '\x1b[<64;5;3M',
      '\x1b[<65;5;3M',
      '\x1b[<66;5;3M',
      '\x1b[<67;5;3M',
      '\x1b[<92;5;3M',
    ]) {
      expect(isSgrMotionReport(report)).toBe(false);
    }
  });

  it('X10: a move with no button, or a drag, is motion', () => {
    expect(isX10MotionReport(x10(35, 5, 3))).toBe(true);
    expect(isX10MotionReport(x10(32, 5, 3))).toBe(true);
    expect(isX10MotionReport(x10(34, 223, 223))).toBe(true);
  });

  it('X10: presses, releases and wheel steps are not motion', () => {
    for (const code of [0, 1, 2, 3, 4, 16, 64, 65]) {
      expect(isX10MotionReport(x10(code, 5, 3))).toBe(false);
    }
  });

  it('anything but exactly one report is not motion', () => {
    for (const data of [
      '',
      'a',
      '\x1b[<35;5;3',
      '\x1b[<35;5M',
      '\x1b[<35;5;3Mx',
      'x\x1b[<35;5;3M',
      '\x1b[<35;5;3M\x1b[<35;6;3M',
      '\x1b[<a;5;3M',
      '\x1b[35;5;3M',
      '\x1b[M',
      '\x1b[MC%',
      `${x10(35, 5, 3)}x`,
      '\x1b[MC%\x1f',
      '\x1b[MC%Ā',
      '\x1b[I',
    ]) {
      expect(isSgrMotionReport(data)).toBe(false);
      expect(isX10MotionReport(data)).toBe(false);
    }
  });

  it('each reads only its own encoding', () => {
    expect(isSgrMotionReport(x10(35, 5, 3))).toBe(false);
    expect(isX10MotionReport('\x1b[<35;5;3M')).toBe(false);
  });
});
