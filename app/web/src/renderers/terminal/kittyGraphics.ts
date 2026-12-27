/** The kitty graphics protocol's commands, `ESC _ G <control> ; <base64> ESC \`, found in output. */

/** The longest control part (the keys before the `;`) of a command that is read. */
export const MAX_CONTROL_BYTES = 1024;
/** The most base64 one image may have, over all its chunks. */
export const MAX_ENCODED_BYTES = 12 * 1024 * 1024;

export interface GraphicsCommand {
  /** The control keys, each a letter, with their values as text. */
  readonly keys: ReadonlyMap<string, string>;
  /**
   * The base64 after the `;`, or null when it isn't kept: it is longer than `MAX_ENCODED_BYTES`,
   * or the command has no use for it.
   */
  readonly payload: string | null;
}

/** A place in the output where the adapter does something once xterm has parsed the bytes before it. */
export interface GraphicsCut {
  /** The offset just after the command, or after what cut it short. */
  readonly at: number;
  /** The command that ended there, or null for an unfinished one: CAN, SUB or another escape came. */
  readonly command: GraphicsCommand | null;
}

const ESC = 0x1b;
const CAN = 0x18;
const SUB = 0x1a;
const APC = 0x5f; // _
const GRAPHICS = 0x47; // G
const ST = 0x5c; // \
const SEMICOLON = 0x3b;

const latin1 = new TextDecoder('latin1');
const EMPTY = new Uint8Array(0);

/**
 * Bytes added in pieces and kept in one block, so what they take is at most twice their length,
 * however small the pieces are and whatever they were cut from.
 */
export class Bytes {
  private block: Uint8Array = EMPTY;
  length = 0;

  /** The bytes of memory held. */
  get held(): number {
    return this.block.length;
  }

  add(bytes: Uint8Array): void {
    const length = this.length + bytes.length;
    if (length > this.block.length) {
      const block = new Uint8Array(Math.max(length, this.length * 2));
      block.set(this.block.subarray(0, this.length));
      this.block = block;
    }
    this.block.set(bytes, this.length);
    this.length = length;
  }

  text(): string {
    return latin1.decode(this.block.subarray(0, this.length));
  }

  clear(): void {
    this.block = EMPTY;
    this.length = 0;
  }
}

const enum State {
  Ground,
  Escape,
  /** After `ESC _`. */
  Start,
  Command,
  /** An ESC inside a command: its end, if a `\` follows. */
  CommandEscape,
}

/** The keys of a control part, or null when it isn't `k=value` pairs with one-letter keys. */
function parseKeys(control: string): Map<string, string> | null {
  const keys = new Map<string, string>();
  if (control === '') return keys;
  for (const pair of control.split(',')) {
    if (!/^[A-Za-z]=[^=]*$/.test(pair)) return null;
    keys.set(pair.charAt(0), pair.slice(2));
  }
  return keys;
}

/** Whether a command's data may be an image's, or the next chunk of one, sent in the output. */
function hasImageData(keys: ReadonlyMap<string, string>): boolean {
  return ['t', 'T'].includes(keys.get('a') ?? 't') && (keys.get('t') ?? 'd') === 'd';
}

/**
 * Whether an escape is open at `end`, in output that is outside one at `from`. As in xterm, a
 * control character other than CAN and SUB is run and leaves the escape open.
 */
function endsInEscape(bytes: Uint8Array, from: number, end: number): boolean {
  for (let i = end - 1; i >= from; i -= 1) {
    const byte = bytes[i] ?? 0;
    if (byte === ESC) return true;
    if (byte === CAN || byte === SUB || (byte >= 0x20 && byte !== 0x7f)) return false;
  }
  return false;
}

/**
 * Finds graphics commands in the output, however it is split into writes. xterm.js 6 drops every
 * APC string and has no hook for one, so they are read from the bytes, as `PaintStartScanner` finds
 * paint starts. An ESC starts a new sequence in any state, as in xterm, so `ESC _` always opens an
 * APC. The output itself goes on to xterm unchanged.
 */
export class GraphicsScanner {
  private state: State = State.Ground;
  private readonly control = new Bytes();
  private readonly data = new Bytes();
  /** The `;` has come. */
  private inData = false;
  /** Whether the data is kept. */
  private wanted = true;

  scan(bytes: Uint8Array): GraphicsCut[] {
    const cuts: GraphicsCut[] = [];
    let i = 0;
    while (i < bytes.length) {
      if (this.state === State.Ground) {
        // Output is full of escapes and has few underscores, so this looks for those.
        const underscore = bytes.indexOf(APC, i);
        if (endsInEscape(bytes, i, underscore < 0 ? bytes.length : underscore)) {
          this.state = underscore < 0 ? State.Escape : State.Start;
        }
        if (underscore < 0) return cuts;
        i = underscore + 1;
        continue;
      }
      if (this.state === State.Command) {
        const end = this.commandEnd(bytes, i);
        this.keep(bytes.subarray(i, end));
        if (end === bytes.length) return cuts;
        i = end + 1;
        if (bytes[end] === ESC) {
          this.state = State.CommandEscape;
        } else {
          this.reset(State.Ground);
          cuts.push({ at: i, command: null });
        }
        continue;
      }
      const byte = bytes[i] ?? 0;
      if (this.state === State.CommandEscape) {
        if (byte === ST) {
          i += 1;
          cuts.push({ at: i, command: this.command() });
          this.reset(State.Ground);
        } else {
          // Another sequence began: this byte is read again as the one after its ESC.
          this.reset(State.Escape);
          cuts.push({ at: i, command: null });
        }
        continue;
      }
      i += 1;
      if (this.state === State.Start) {
        this.reset(byte === GRAPHICS ? State.Command : byte === ESC ? State.Escape : State.Ground);
      } else if (byte === APC) {
        this.state = State.Start;
      } else if (byte === CAN || byte === SUB || (byte >= 0x20 && byte !== 0x7f)) {
        this.state = State.Ground;
      }
    }
    return cuts;
  }

  /** The offset of the next ESC, CAN or SUB from `from`, or the end. */
  private commandEnd(bytes: Uint8Array, from: number): number {
    for (let i = from; i < bytes.length; i += 1) {
      const byte = bytes[i];
      if (byte === ESC || byte === CAN || byte === SUB) return i;
    }
    return bytes.length;
  }

  /** Keeps the control part up to its bound, and then the data only while it may be used. */
  private keep(bytes: Uint8Array): void {
    let data = bytes;
    if (!this.inData) {
      const semicolon = bytes.indexOf(SEMICOLON);
      const end = semicolon < 0 ? bytes.length : semicolon;
      // One byte past the bound says that it is too long.
      const room = MAX_CONTROL_BYTES + 1 - this.control.length;
      this.control.add(bytes.subarray(0, Math.min(end, room)));
      if (semicolon < 0) return;
      this.inData = true;
      const keys = this.keys();
      this.wanted = keys !== null && hasImageData(keys);
      data = bytes.subarray(semicolon + 1);
    }
    if (!this.wanted) return;
    if (this.data.length + data.length > MAX_ENCODED_BYTES) {
      this.wanted = false;
      this.data.clear();
    } else {
      this.data.add(data);
    }
  }

  private reset(state: State): void {
    this.state = state;
    this.control.clear();
    this.data.clear();
    this.inData = false;
    this.wanted = true;
  }

  private keys(): Map<string, string> | null {
    return this.control.length > MAX_CONTROL_BYTES ? null : parseKeys(this.control.text());
  }

  private command(): GraphicsCommand | null {
    const keys = this.keys();
    if (keys === null) return null;
    return { keys, payload: this.wanted ? this.data.text() : null };
  }
}
