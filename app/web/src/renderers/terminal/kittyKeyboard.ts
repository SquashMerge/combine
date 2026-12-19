/**
 * The kitty keyboard protocol's flags, kept as Ghostty (herdr-core's terminal) keeps them, and the
 * keys Combine encodes while a program has asked for its first level, "disambiguate escape codes"
 * (#393). Only that flag is honoured: the other levels change nothing Combine sends.
 *
 * The one rule wherever the adapter can't follow Ghostty exactly: its flags must never include
 * one the core's don't, so Combine never encodes a key the program didn't ask for. Every
 * difference errs towards the legacy bytes Combine always sent.
 */

/** Flag 1, disambiguate escape codes. */
export const DISAMBIGUATE = 1;

/** The largest flags value: the protocol defines five flags (Ghostty's `u5`). */
const MAX_FLAGS = 0b11111;

/** Ghostty's stack depth. */
const DEPTH = 8;

/**
 * One screen's flags: a ring of eight entries, as Ghostty's `KeyFlagStack`. A push past the eighth
 * entry overwrites the oldest; popping as many as the ring holds, or more, clears it all.
 */
export class KittyFlagStack {
  private readonly entries: number[] = new Array<number>(DEPTH).fill(0);
  private index = 0;

  /** The flags in force. */
  current(): number {
    return this.entries[this.index] ?? 0;
  }

  push(flags: number): void {
    this.index = (this.index + 1) % DEPTH;
    this.entries[this.index] = flags;
  }

  pop(count: number): void {
    if (count >= DEPTH) {
      this.reset();
      return;
    }
    for (let n = 0; n < count; n += 1) {
      this.entries[this.index] = 0;
      this.index = (this.index + DEPTH - 1) % DEPTH;
    }
  }

  /**
   * A pop of one or of none, not knowing which: pops one, then keeps at each level only the flags
   * of both the entry there and the one above it, so whichever happened, the flags at every
   * level are a subset of the core's at the same level.
   */
  popOneOrNone(): void {
    const before = [...this.entries];
    for (let depth = 1; depth < DEPTH; depth += 1) {
      const at = (this.index - depth + DEPTH) % DEPTH;
      const above = (at + 1) % DEPTH;
      this.entries[at] = (before[at] ?? 0) & (before[above] ?? 0);
    }
    this.entries[this.index] = 0;
    this.index = (this.index + DEPTH - 1) % DEPTH;
  }

  /** Mode 1 replaces the flags in force, 2 sets the given bits, 3 clears them. */
  set(flags: number, mode: 1 | 2 | 3): void {
    const now = this.entries[this.index] ?? 0;
    if (mode === 1) this.entries[this.index] = flags;
    else if (mode === 2) this.entries[this.index] = now | flags;
    else this.entries[this.index] = now & ~flags;
  }

  reset(): void {
    this.entries.fill(0);
    this.index = 0;
  }
}

/** A CSI's parameters as xterm hands them to a handler. */
export type CsiParams = (number | number[])[];

/**
 * The parameters as numbers, or null when one has sub-parameters (`:`), which the kitty mode
 * sequences never use: such a sequence changes nothing. xterm reads a missing parameter as 0, so
 * `CSI > u` arrives as `[0]`, as `CSI > 0 u` does.
 */
function plain(params: CsiParams): number[] | null {
  const numbers: number[] = [];
  for (const param of params) {
    if (typeof param !== 'number') return null;
    numbers.push(param);
  }
  return numbers;
}

/** A flags value Ghostty accepts, or null for one out of range, which it ignores. */
function flagsValue(value: number): number | null {
  return value >= 0 && value <= MAX_FLAGS ? value : null;
}

/**
 * `CSI > flags u`, as Ghostty's stream parser reads it: one parameter is the flags, ignored when
 * out of range; any other count pushes 0.
 */
export function kittyPush(stack: KittyFlagStack, params: CsiParams): void {
  const numbers = plain(params);
  if (numbers === null) return;
  if (numbers.length !== 1) {
    stack.push(0);
    return;
  }
  const flags = flagsValue(numbers[0] ?? 0);
  if (flags !== null) stack.push(flags);
}

/**
 * `CSI < count u`. Ghostty pops one for `CSI < u` and none for `CSI < 0 u`, which xterm reads
 * alike, so that one is `popOneOrNone`. Any other single count pops that many; more than one
 * parameter pops one, as in Ghostty.
 */
export function kittyPop(stack: KittyFlagStack, params: CsiParams): void {
  const numbers = plain(params);
  if (numbers === null) return;
  if (numbers.length !== 1) {
    stack.pop(1);
    return;
  }
  const count = numbers[0] ?? 0;
  if (count === 0) stack.popOneOrNone();
  else stack.pop(count);
}

/**
 * `CSI = flags ; mode u`: mode 1 (also when missing), 2 or 3. Out-of-range flags and any other
 * mode, an explicit 0 included, are ignored, as Ghostty ignores them.
 */
export function kittySet(stack: KittyFlagStack, params: CsiParams): void {
  const numbers = plain(params);
  if (numbers === null) return;
  const flags = flagsValue(numbers[0] ?? 0);
  const mode = numbers.length >= 2 ? numbers[1] : 1;
  if (flags === null || (mode !== 1 && mode !== 2 && mode !== 3)) return;
  stack.set(flags, mode);
}

/** How every herdr-core paint begins: CAN, then DECSTR (SPEC.md, "Terminal backends"). */
const PAINT_START = [0x18, 0x1b, 0x5b, 0x21, 0x70];

/**
 * Finds paint starts in output, however it is split into writes: the scan carries a partial
 * match from one write to the next.
 */
export class PaintStartScanner {
  private matched = 0;

  /** The offsets in `bytes` just after each paint start that ends in them. */
  scan(bytes: Uint8Array): number[] {
    const ends: number[] = [];
    let from = 0;
    if (this.matched === 0) {
      from = bytes.indexOf(PAINT_START[0] ?? 0);
      if (from < 0) return ends;
    }
    for (let i = from; i < bytes.length; i += 1) {
      const byte = bytes[i];
      if (byte === PAINT_START[this.matched]) {
        this.matched += 1;
        if (this.matched === PAINT_START.length) {
          ends.push(i + 1);
          this.matched = 0;
        }
      } else {
        // CAN appears only first in the pattern, so a mismatch restarts at it or at nothing.
        this.matched = byte === PAINT_START[0] ? 1 : 0;
      }
    }
    return ends;
  }
}

/** The key's code point in `CSI code ; modifiers u`, by the DOM key code xterm reads. */
const KEY_CODES: ReadonlyMap<number, number> = new Map([
  [13, 13], // Enter
  [9, 9], // Tab
  [8, 127], // Backspace
  [27, 27], // Escape
]);

/** `KeyboardEvent.DOM_KEY_LOCATION_NUMPAD`. */
const NUMPAD = 3;

/**
 * What a keydown sends under flag 1, or null when it stays legacy. Only the regular Enter, Tab,
 * Backspace and Escape keys are encoded; keypad Enter, which Ghostty encodes as a key of its own
 * (57414), stays legacy. Enter, Tab and Backspace are encoded only with Shift, Alt or Ctrl held;
 * plain ones keep `\r`, `\t` and `\x7f`, so a shell left with the flag on still runs commands.
 * Escape is always encoded, so a program can tell it from the start of a sequence. Cmd is the
 * app's and never reaches here; lock keys are not reported.
 */
export function encodeDisambiguated(event: KeyboardEvent): string | null {
  if (event.location === NUMPAD || event.code === 'NumpadEnter') return null;
  const code = KEY_CODES.get(event.keyCode);
  if (code === undefined) return null;
  const modifiers = (event.shiftKey ? 1 : 0) + (event.altKey ? 2 : 0) + (event.ctrlKey ? 4 : 0);
  if (modifiers === 0) return code === 27 ? '\x1b[27u' : null;
  return `\x1b[${code};${modifiers + 1}u`;
}
