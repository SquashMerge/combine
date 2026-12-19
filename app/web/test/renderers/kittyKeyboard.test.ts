import { describe, expect, it } from 'vitest';
import {
  DISAMBIGUATE,
  encodeDisambiguated,
  applyGhostty,
  applyKitty,
  C1Filter,
  ghosttyReadings,
  KittyFlagStack,
  type KittyOperation,
  PaintStartScanner,
} from '../../src/renderers/terminal/kittyKeyboard';

describe('KittyFlagStack (#393)', () => {
  it('starts with no flags', () => {
    expect(new KittyFlagStack().current()).toBe(0);
  });

  it('push and pop nest, and pop restores the flags beneath', () => {
    const stack = new KittyFlagStack();
    stack.push(1);
    stack.push(5);
    expect(stack.current()).toBe(5);
    stack.pop(1);
    expect(stack.current()).toBe(1);
    stack.pop(1);
    expect(stack.current()).toBe(0);
  });

  it('pop takes a count, and popping past the bottom wraps around the ring as Ghostty does', () => {
    const stack = new KittyFlagStack();
    stack.push(1);
    stack.push(2);
    stack.push(3);
    stack.pop(2);
    expect(stack.current()).toBe(1);
    stack.pop(1);
    stack.pop(1);
    // Ghostty's index wraps to the ring's last entry, which was never written.
    expect(stack.current()).toBe(0);
  });

  it('popping eight or more clears every entry', () => {
    const stack = new KittyFlagStack();
    stack.push(1);
    stack.push(3);
    stack.pop(8);
    expect(stack.current()).toBe(0);
    stack.pop(1);
    expect(stack.current()).toBe(0);
  });

  it('a ninth push overwrites the oldest entry', () => {
    const stack = new KittyFlagStack();
    stack.set(7, 1);
    for (let n = 1; n <= 8; n += 1) stack.push(n);
    expect(stack.current()).toBe(8);
    stack.pop(7);
    expect(stack.current()).toBe(1);
    // The bottom entry (7) is gone: the eighth push wrapped onto it.
    stack.pop(1);
    expect(stack.current()).toBe(0);
  });

  it('set replaces, ORs or clears bits of the flags in force', () => {
    const stack = new KittyFlagStack();
    stack.set(1, 1);
    expect(stack.current()).toBe(1);
    stack.set(4, 2);
    expect(stack.current()).toBe(5);
    stack.set(1, 3);
    expect(stack.current()).toBe(4);
    stack.set(2, 1);
    expect(stack.current()).toBe(2);
  });

  it('reset clears every entry', () => {
    const stack = new KittyFlagStack();
    stack.push(1);
    stack.push(1);
    stack.reset();
    expect(stack.current()).toBe(0);
    expect(DISAMBIGUATE).toBe(1);
  });
});

/**
 * Ghostty's CSI parameter parsing (`Parser.zig` at the pinned commit), kept apart from the
 * adapter's model: `;` stores the field read so far (0 when empty) unless 24 are stored already;
 * digits accumulate, saturating at 16 bits; at the final byte the last field is stored only if
 * it had digits, and a CSI with 24 fields stored or more is ignored (null).
 */
function ghosttyParse(raw: string): number[] | null {
  const params: number[] = [];
  let acc = 0;
  let digits = 0;
  for (const c of raw) {
    if (c === ';') {
      if (params.length >= 24) continue;
      params.push(acc);
      acc = 0;
      digits = 0;
    } else {
      acc = Math.min(acc * 10 + Number(c), 65535);
      digits += 1;
    }
  }
  if (params.length >= 24) return null;
  if (digits > 0) params.push(acc);
  return params;
}

/** xterm's: every field, empty ones as 0 (its zero default mode). */
function xtermParse(raw: string): number[] {
  return raw.split(';').map((field) => (field === '' ? 0 : Number(field)));
}

function stackOf(flags: number[]): KittyFlagStack {
  const stack = new KittyFlagStack();
  for (const f of flags) stack.push(f);
  return stack;
}

/** The flags `raw` leaves at the top of `start`, in Combine and in the core. */
function both(start: number[], operation: KittyOperation, raw: string): [number[], number[]] {
  const combine = stackOf(start);
  applyKitty(combine, operation, xtermParse(raw));
  const core = stackOf(start);
  const params = ghosttyParse(raw);
  if (params !== null) applyGhostty(core, operation, params);
  return [combine.levels(), core.levels()];
}

describe('the mode sequences\' parameters, as Ghostty reads them (#393)', () => {
  it('push: one parameter is the flags; out of range is ignored; any other count pushes 0', () => {
    const stack = new KittyFlagStack();
    applyKitty(stack, '>', [1]);
    expect(stack.current()).toBe(1);
    applyKitty(stack, '>', [33]);
    applyKitty(stack, '>', [32]);
    expect(stack.current()).toBe(1);
    applyKitty(stack, '>', [31]);
    expect(stack.current()).toBe(31);
    applyKitty(stack, '>', [1, 2]);
    expect(stack.current()).toBe(0);
    applyKitty(stack, '<', [2]);
    expect(stack.current()).toBe(1);
    // Sub-parameters: Ghostty ignores the sequence.
    applyKitty(stack, '>', [[1, 2]]);
    expect(stack.current()).toBe(1);
  });

  it('set: mode 1 when missing, 2 and 3; out-of-range flags and other modes are ignored', () => {
    const stack = stackOf([1]);
    applyKitty(stack, '=', [33]);
    applyKitty(stack, '=', [0, 4]);
    applyKitty(stack, '=', [1, 0, 0]);
    expect(stack.current()).toBe(1);
    applyKitty(stack, '=', [4]);
    expect(stack.current()).toBe(4);
    applyKitty(stack, '=', [1, 2]);
    expect(stack.current()).toBe(5);
    applyKitty(stack, '=', [4, 3]);
    expect(stack.current()).toBe(1);
    applyKitty(stack, '=', [0, 1, 7]);
    expect(stack.current()).toBe(0);
  });

  it('pop: a count pops that many; more than one parameter pops one', () => {
    const stack = stackOf([1, 2, 3, 4]);
    applyKitty(stack, '<', [2]);
    expect(stack.current()).toBe(2);
    applyKitty(stack, '<', [5, 9]);
    expect(stack.current()).toBe(1);
  });

  it('a final 0 may be an empty field Ghostty dropped: only flags both readings leave are kept', () => {
    expect(ghosttyReadings([0])).toEqual([[0], []]);
    expect(ghosttyReadings([0, 0])).toEqual([[0, 0], [0]]);
    expect(ghosttyReadings([2, 0])).toEqual([[2, 0], [2]]);
    expect(ghosttyReadings([0, 1])).toEqual([[0, 1]]);
    // `CSI < u` pops one in Ghostty, `CSI < 0 u` none.
    const none = stackOf([1, 0]);
    applyKitty(none, '<', [0]);
    expect(none.current()).toBe(0);
    const nested = stackOf([1, 1]);
    applyKitty(nested, '<', [0]);
    expect(nested.current()).toBe(1);
    // `CSI = 0 ; u` after a push of 1: Ghostty reads [0], replacing the flags with 0.
    const set = stackOf([1]);
    applyKitty(set, '=', [0, 0]);
    expect(set.current()).toBe(0);
    // `CSI < 2 ; u` after pushes of 1 then 0: Ghostty reads [2], popping both.
    const pop = stackOf([1, 0]);
    applyKitty(pop, '<', [2, 0]);
    expect(pop.current()).toBe(0);
  });

  it('Ghostty ignores a CSI with 24 separators or more, and xterm reads a trailing empty field as 0', () => {
    const over = `1;1${';0'.repeat(24)}`;
    expect(ghosttyParse(over)).toBeNull();
    const stack = new KittyFlagStack();
    applyKitty(stack, '=', xtermParse(over));
    expect(stack.current()).toBe(0);
    expect(ghosttyReadings(xtermParse(`1;1${';0'.repeat(22)}`))).toHaveLength(2);
    expect(ghosttyParse('0;')).toEqual([0]);
    expect(xtermParse('0;')).toEqual([0, 0]);
  });

  it('never leaves a flag at any level that the core lacks there, for every small parameter list', () => {
    // Every list of one to three fields, each empty, 0, 1, 2 or 33 (one empty field is no
    // parameters at all).
    const fields = ['', '0', '1', '2', '33'];
    let lists = fields.map((field) => [field]);
    const all: string[] = [];
    for (let count = 1; count <= 3; count += 1) {
      all.push(...lists.map((list) => list.join(';')));
      lists = lists.flatMap((list) => fields.map((field) => [...list, field]));
    }
    expect(new Set(all).size).toBe(155);
    const starts = [[], [1], [1, 0], [0, 1], [1, 1], [3, 1, 0], [1, 0, 1], [0, 0, 1, 1]];
    let checked = 0;
    for (const start of starts) {
      for (const operation of ['>', '<', '='] as const) {
        for (const raw of all) {
          const [combine, core] = both(start, operation, raw);
          const extra = combine.map((flags, depth) => flags & ~(core[depth] ?? 0));
          expect([start, operation, raw, extra]).toEqual([start, operation, raw, new Array(8).fill(0)]);
          checked += 1;
        }
      }
    }
    expect(checked).toBeGreaterThan(3000);
  });

  it('matches Ghostty exactly when the parameters leave no doubt', () => {
    for (const [start, operation, raw] of [
      [[1], '<', '1'],
      [[1, 0], '<', '2'],
      [[1], '=', '0;1'],
      [[0], '=', '1;2'],
      [[3], '=', '1;3'],
      [[], '>', '1'],
      [[], '>', '33'],
    ] as Array<[number[], KittyOperation, string]>) {
      const [combine, core] = both(start, operation, raw);
      expect([start, operation, raw, combine]).toEqual([start, operation, raw, core]);
    }
  });
});

describe('PaintStartScanner (#393)', () => {
  const bytes = (text: string): Uint8Array => new TextEncoder().encode(text);

  it('finds CAN then DECSTR, however the writes split it', () => {
    const stream = 'ab\x18\x1b[!p\x1b[=0;1u\x1b[?1049l\x1b[!pcd\x18\x1b[!p';
    const whole = new PaintStartScanner().scan(bytes(stream));
    expect(whole).toEqual([7, 33]);
    for (let cut = 0; cut <= stream.length; cut += 1) {
      const scanner = new PaintStartScanner();
      const first = scanner.scan(bytes(stream.slice(0, cut)));
      const second = scanner.scan(bytes(stream.slice(cut))).map((end) => end + cut);
      expect([...first, ...second]).toEqual(whole);
    }
  });

  it('a DECSTR without CAN, or with anything between, is not a paint start', () => {
    const scanner = new PaintStartScanner();
    expect(scanner.scan(bytes('\x1b[!p\x18x\x1b[!p\x18\x18\x1b[!p'))).toEqual([16]);
  });
});

describe('C1Filter (#393)', () => {
  const from = (...values: number[]): Uint8Array => Uint8Array.from(values);
  const list = (bytes: Uint8Array): number[] => [...bytes];

  it('turns each UTF-8 C1 control into two CANs, and marks the end of each C1 CSI', () => {
    const filter = new C1Filter();
    const out = filter.filter(from(0x61, 0xc2, 0x9b, 0x3e, 0x31, 0x75, 0xc2, 0x85, 0xc2, 0x80, 0xc2, 0x9f));
    expect(list(out.bytes)).toEqual([0x61, 0x18, 0x18, 0x3e, 0x31, 0x75, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18]);
    expect(out.csiEnds).toEqual([3]);
  });

  it('leaves other bytes alone: other UTF-8, raw C1 bytes and C2 before anything else', () => {
    const filter = new C1Filter();
    // é, U+00A0, U+0100, a raw 9B, and C2 C2 A0.
    const bytes = from(0xc3, 0xa9, 0xc2, 0xa0, 0xc4, 0x80, 0x9b, 0x3e, 0xc2, 0xc2, 0xa0, 0x41);
    const out = filter.filter(bytes);
    expect(list(out.bytes)).toEqual(list(bytes));
    expect(out.csiEnds).toEqual([]);
  });

  it('holds a C2 that ends a write for the next one', () => {
    const filter = new C1Filter();
    const first = filter.filter(from(0x61, 0xc2));
    expect(list(first.bytes)).toEqual([0x61]);
    const second = filter.filter(from(0x9b, 0x3e, 0x31, 0x75));
    expect(list(second.bytes)).toEqual([0x18, 0x18, 0x3e, 0x31, 0x75]);
    expect(second.csiEnds).toEqual([2]);
    // A held C2 that pairs with nothing goes on unchanged.
    filter.filter(from(0xc2));
    expect(list(filter.filter(from(0xa9)).bytes)).toEqual([0xc2, 0xa9]);
    // A write of a lone C2 gives nothing yet.
    expect(list(filter.filter(from(0xc2)).bytes)).toEqual([]);
    expect(list(filter.filter(from(0xc2, 0x9b)).bytes)).toEqual([0xc2, 0x18, 0x18]);
  });

  it('gives the same bytes however the writes split them', () => {
    const stream = from(0x41, 0xc2, 0x9b, 0x3e, 0x31, 0x75, 0xc2, 0xc2, 0x85, 0x1b, 0x5b, 0xc2, 0xa0);
    const whole = new C1Filter().filter(stream);
    for (let cut = 0; cut <= stream.length; cut += 1) {
      const filter = new C1Filter();
      const first = filter.filter(stream.subarray(0, cut));
      const second = filter.filter(stream.subarray(cut));
      expect([cut, [...list(first.bytes), ...list(second.bytes)]]).toEqual([cut, list(whole.bytes)]);
      const ends = [...first.csiEnds, ...second.csiEnds.map((end) => end + first.bytes.length)];
      expect([cut, ends]).toEqual([cut, whole.csiEnds]);
    }
  });
});

describe('encodeDisambiguated (#393)', () => {
  function key(keyCode: number, init: KeyboardEventInit = {}): KeyboardEvent {
    const event = new KeyboardEvent('keydown', init);
    Object.defineProperty(event, 'keyCode', { value: keyCode });
    return event;
  }

  it('encodes modified Enter, Tab and Backspace, and any Escape, as Ghostty does', () => {
    const cases: Array<[number, KeyboardEventInit, string | null]> = [
      [13, {}, null],
      [13, { shiftKey: true }, '\x1b[13;2u'],
      [13, { altKey: true }, '\x1b[13;3u'],
      [13, { ctrlKey: true }, '\x1b[13;5u'],
      [13, { ctrlKey: true, shiftKey: true }, '\x1b[13;6u'],
      [13, { ctrlKey: true, altKey: true, shiftKey: true }, '\x1b[13;8u'],
      [9, {}, null],
      [9, { shiftKey: true }, '\x1b[9;2u'],
      [9, { ctrlKey: true }, '\x1b[9;5u'],
      [8, {}, null],
      [8, { altKey: true }, '\x1b[127;3u'],
      [8, { ctrlKey: true }, '\x1b[127;5u'],
      [27, {}, '\x1b[27u'],
      [27, { shiftKey: true }, '\x1b[27;2u'],
      [27, { ctrlKey: true }, '\x1b[27;5u'],
      [65, { ctrlKey: true }, null],
      [86, { ctrlKey: true }, null],
      [13, { ctrlKey: true, code: 'NumpadEnter' }, null],
      [13, { ctrlKey: true, location: 3 }, null],
      [27, { location: 3 }, null],
    ];
    for (const [code, init, expected] of cases) {
      expect([code, init, encodeDisambiguated(key(code, init))]).toEqual([code, init, expected]);
    }
  });
});
