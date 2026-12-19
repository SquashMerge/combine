import { describe, expect, it } from 'vitest';
import {
  DISAMBIGUATE,
  encodeDisambiguated,
  KittyFlagStack,
  kittyPop,
  kittyPush,
  kittySet,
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

describe('the mode sequences\' parameters, as Ghostty reads them (#393)', () => {
  function stackOf(flags: number[]): KittyFlagStack {
    const stack = new KittyFlagStack();
    for (const f of flags) stack.push(f);
    return stack;
  }

  it('push: one parameter is the flags; out of range is ignored; any other count pushes 0', () => {
    const stack = new KittyFlagStack();
    kittyPush(stack, [1]);
    expect(stack.current()).toBe(1);
    kittyPush(stack, [33]);
    kittyPush(stack, [32]);
    expect(stack.current()).toBe(1);
    kittyPush(stack, [31]);
    expect(stack.current()).toBe(31);
    kittyPush(stack, [1, 2]);
    expect(stack.current()).toBe(0);
    kittyPop(stack, [2]);
    expect(stack.current()).toBe(1);
    // Sub-parameters: the sequence changes nothing.
    kittyPush(stack, [[1, 2]]);
    expect(stack.current()).toBe(1);
  });

  it('set: mode 1 when missing, 2 and 3; out-of-range flags and other modes, 0 included, are ignored', () => {
    const stack = stackOf([1]);
    kittySet(stack, [33]);
    kittySet(stack, [0, 0]);
    kittySet(stack, [0, 4]);
    expect(stack.current()).toBe(1);
    kittySet(stack, [4]);
    expect(stack.current()).toBe(4);
    kittySet(stack, [1, 2]);
    expect(stack.current()).toBe(5);
    kittySet(stack, [4, 3]);
    expect(stack.current()).toBe(1);
    kittySet(stack, [0, 1, 7]);
    expect(stack.current()).toBe(0);
  });

  it('pop: a count pops that many; more than one parameter pops one', () => {
    const stack = stackOf([1, 2, 3, 4]);
    kittyPop(stack, [2]);
    expect(stack.current()).toBe(2);
    kittyPop(stack, [5, 9]);
    expect(stack.current()).toBe(1);
  });

  it('`CSI < u` and `CSI < 0 u` read alike: one is popped, and no level keeps flags either reading lacks', () => {
    // Push 1, push 0 then a pop of none: the core stays at 0. Combine must not uncover the 1.
    const none = stackOf([1, 0]);
    kittyPop(none, [0]);
    expect(none.current()).toBe(0);
    // Push 1 then a pop of one over nothing: both readings agree.
    const one = stackOf([1]);
    kittyPop(one, [0]);
    expect(one.current()).toBe(0);
    // Nested pushes of the same flags still come back.
    const nested = stackOf([1, 1]);
    kittyPop(nested, [0]);
    expect(nested.current()).toBe(1);
    // Deeper levels stay a subset of the core's under both readings.
    const deep = stackOf([1, 0, 1]);
    kittyPop(deep, [0]);
    expect(deep.current()).toBe(0);
    kittyPop(deep, [1]);
    expect(deep.current()).toBe(0);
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
