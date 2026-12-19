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

  /** The flags at each level, the one in force first. */
  levels(): number[] {
    return Array.from({ length: DEPTH }, (_, depth) => this.entries[this.at(depth)] ?? 0);
  }

  /** Sets the flags at each level, the one in force first. */
  setLevels(levels: readonly number[]): void {
    for (let depth = 0; depth < DEPTH; depth += 1) this.entries[this.at(depth)] = levels[depth] ?? 0;
  }

  clone(): KittyFlagStack {
    const copy = new KittyFlagStack();
    copy.setLevels(this.levels());
    return copy;
  }

  private at(depth: number): number {
    return (this.index - depth + DEPTH) % DEPTH;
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

/** Ghostty's `Parser.MAX_PARAMS`: a CSI with this many separators or more is ignored. */
const MAX_PARAMS = 24;

/** A flags value Ghostty accepts, or null for one out of range, which it ignores. */
function flagsValue(value: number): number | null {
  return value >= 0 && value <= MAX_FLAGS ? value : null;
}

/** A kitty mode sequence: `CSI > … u` push, `CSI < … u` pop, `CSI = … u` set. */
export type KittyOperation = '>' | '<' | '=';

/**
 * Applies one sequence to `stack` with the parameters Ghostty's parser produced, as Ghostty's
 * `stream.zig` (pinned commit 1e5cdb86) dispatches it:
 * - push: one parameter is the flags, ignored when out of range; any other count pushes 0;
 * - pop: one parameter is the count (0 pops none, 8 or more clears); any other count pops one;
 * - set: flags (0 when missing, ignored when out of range) and mode 1 (also when missing), 2 or
 *   3; any other mode, 0 included, is ignored.
 */
export function applyGhostty(stack: KittyFlagStack, operation: KittyOperation, params: readonly number[]): void {
  if (operation === '>') {
    if (params.length !== 1) {
      stack.push(0);
      return;
    }
    const flags = flagsValue(params[0] ?? 0);
    if (flags !== null) stack.push(flags);
  } else if (operation === '<') {
    stack.pop(params.length === 1 ? (params[0] ?? 0) : 1);
  } else {
    const flags = flagsValue(params.length >= 1 ? (params[0] ?? 0) : 0);
    const mode = params.length >= 2 ? params[1] : 1;
    if (flags === null || (mode !== 1 && mode !== 2 && mode !== 3)) return;
    stack.set(flags, mode);
  }
}

/**
 * The parameter lists Ghostty's parser could have produced for the bytes xterm parsed into
 * `params`, or [] when Ghostty ignores the sequence. xterm reads an empty field as 0, as Ghostty
 * does for every field but the last, which Ghostty keeps only when it has digits: so a final 0
 * may have been an empty field Ghostty dropped (`CSI = 0 ; u` is `[0]` to Ghostty, `[0, 0]` to
 * xterm; `CSI < u` is `[]`, and `[0]` to xterm). Ghostty ignores a CSI with `MAX_PARAMS`
 * separators or more, and any with sub-parameters (`:`) outside SGR. Values too large for
 * Ghostty's 16 bits saturate there, which changes no outcome here: such flags and modes are out
 * of range, and such counts clear the stack, either way.
 */
export function ghosttyReadings(params: CsiParams): number[][] {
  const numbers: number[] = [];
  for (const param of params) {
    if (typeof param !== 'number') return [];
    numbers.push(param);
  }
  if (numbers.length > MAX_PARAMS) return [];
  if (numbers.length === 0) return [[]];
  const readings = [numbers];
  if (numbers[numbers.length - 1] === 0) readings.push(numbers.slice(0, -1));
  return readings;
}

/**
 * Applies a kitty mode sequence xterm parsed. When the parameters have more than one Ghostty
 * reading, the stack keeps at each level only the flags every reading's outcome has there: the
 * adapter's flags at every level stay a subset of the core's, so it never encodes a key the
 * core's flags don't ask for.
 */
export function applyKitty(stack: KittyFlagStack, operation: KittyOperation, params: CsiParams): void {
  const readings = ghosttyReadings(params);
  if (readings.length === 0) return;
  let common: number[] | null = null;
  for (const reading of readings) {
    const outcome = stack.clone();
    applyGhostty(outcome, operation, reading);
    const levels = outcome.levels();
    common = common === null ? levels : common.map((flags, depth) => flags & (levels[depth] ?? 0));
  }
  if (common !== null) stack.setLevels(common);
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

const CAN = 0x18;
/** The UTF-8 lead byte of U+0080 to U+00BF. */
const C2 = 0xc2;
/** The second byte of U+009B, the C1 CSI. */
const C1_CSI = 0x9b;

/**
 * Takes the C1 controls, U+0080 to U+009F, out of UTF-8 output before xterm parses it, however
 * the writes split them. Ghostty decodes UTF-8 and ignores a C1 control it decodes, so U+009B
 * followed by `>1u` leaves the core's flags alone, while xterm.js reads U+009B as CSI and would
 * push. Each C1 control's two bytes (C2 80 to C2 9F) become two CANs, the same length: CAN
 * starts nothing, so xterm can't run a sequence the core didn't, and in ground state it shows
 * nothing, as Ghostty shows nothing, and prints what follows. Inside a sequence Ghostty reads
 * the raw bytes instead, and a raw 9B there can start a CSI the core does run; so each C1 CSI
 * also clears the flags (`csiEnds`), which keeps the adapter's flags a subset of the core's
 * either way. A C2 at the end of a write is held for the next one, as xterm's own decoder would
 * hold it. Other high bytes are left alone.
 */
export class C1Filter {
  private held = false;

  /** The bytes to give xterm, and the offsets in them just after each C1 CSI. */
  filter(bytes: Uint8Array): { bytes: Uint8Array; csiEnds: number[] } {
    const csiEnds: number[] = [];
    if (!this.held && bytes.indexOf(C2) < 0) return { bytes, csiEnds };
    let input = bytes;
    if (this.held) {
      input = new Uint8Array(bytes.length + 1);
      input[0] = C2;
      input.set(bytes, 1);
    }
    this.held = input.length > 0 && input[input.length - 1] === C2;
    const end = this.held ? input.length - 1 : input.length;
    let out: Uint8Array | null = null;
    for (let i = 0; i + 1 < end; i += 1) {
      const next = input[i + 1] ?? 0;
      if (input[i] === C2 && next >= 0x80 && next <= 0x9f) {
        out ??= input === bytes ? input.slice(0, end) : input;
        out[i] = CAN;
        out[i + 1] = CAN;
        if (next === C1_CSI) csiEnds.push(i + 2);
        i += 1;
      }
    }
    const given = out ?? input;
    return { bytes: given.length === end ? given : given.subarray(0, end), csiEnds };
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
