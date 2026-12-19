/**
 * The kitty keyboard protocol's flags, kept as Ghostty (herdr-core's terminal) keeps them, and the
 * keys Combine encodes while a program has asked for its first level, "disambiguate escape codes"
 * (#393). Only that flag is honoured: the other levels change nothing Combine sends.
 */

/** Flag 1, disambiguate escape codes. */
export const DISAMBIGUATE = 1;

/** The five flags the protocol defines; higher bits are dropped, as Ghostty drops them. */
const FLAG_BITS = 0b11111;

/** Ghostty's stack depth. */
const DEPTH = 8;

function flagsOf(value: number): number {
  return value & FLAG_BITS;
}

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

  /** `CSI > flags u`. */
  push(flags: number): void {
    this.index = (this.index + 1) % DEPTH;
    this.entries[this.index] = flagsOf(flags);
  }

  /** `CSI < count u`. */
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

  /** `CSI = flags ; mode u`: 1 replaces the flags in force, 2 sets the given bits, 3 clears them. */
  set(flags: number, mode: number): void {
    const value = flagsOf(flags);
    const now = this.entries[this.index] ?? 0;
    if (mode === 1) this.entries[this.index] = value;
    else if (mode === 2) this.entries[this.index] = now | value;
    else if (mode === 3) this.entries[this.index] = now & ~value;
  }

  reset(): void {
    this.entries.fill(0);
    this.index = 0;
  }
}

/** The key's code point in `CSI code ; modifiers u`, by the DOM key code xterm reads. */
const KEY_CODES: ReadonlyMap<number, number> = new Map([
  [13, 13], // Enter
  [9, 9], // Tab
  [8, 127], // Backspace
  [27, 27], // Escape
]);

/**
 * What a keydown sends under flag 1, or null when it stays legacy. Enter, Tab and Backspace are
 * encoded only with Shift, Alt or Ctrl held; plain ones keep `\r`, `\t` and `\x7f`, so a shell
 * left with the flag on still runs commands. Escape is always encoded, so a program can tell it
 * from the start of a sequence. Cmd is the app's and never reaches here; lock keys are not
 * reported.
 */
export function encodeDisambiguated(event: KeyboardEvent): string | null {
  const code = KEY_CODES.get(event.keyCode);
  if (code === undefined) return null;
  const modifiers = (event.shiftKey ? 1 : 0) + (event.altKey ? 2 : 0) + (event.ctrlKey ? 4 : 0);
  if (modifiers === 0) return code === 27 ? '\x1b[27u' : null;
  return `\x1b[${code};${modifiers + 1}u`;
}
