import { describe, expect, it } from 'vitest';
import {
  DISAMBIGUATE,
  encodeDisambiguated,
  KittyFlagStack,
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
    stack.set(31, 9);
    expect(stack.current()).toBe(2);
  });

  it('keeps only the five defined flags', () => {
    const stack = new KittyFlagStack();
    stack.push(0x21);
    expect(stack.current()).toBe(1);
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
    ];
    for (const [code, init, expected] of cases) {
      expect([code, init, encodeDisambiguated(key(code, init))]).toEqual([code, init, expected]);
    }
  });
});
