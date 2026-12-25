import type { Terminal } from '@xterm/xterm';

/** The kitty graphics protocol's placeholder cell. */
const PLACEHOLDER = 0x10eeee;
/** The marks a placeholder can carry: its row, its column and the image ID's high byte. */
const MAX_MARKS = 3;
/** The protocol's own marks in order, as inclusive ranges (kitty's `rowcolumn-diacritics.txt`). */
const MARKS: readonly (readonly [number, number])[] = [
  [0x305, 0x305], [0x30d, 0x30e], [0x310, 0x310], [0x312, 0x312], [0x33d, 0x33f], [0x346, 0x346],
  [0x34a, 0x34c], [0x350, 0x352], [0x357, 0x357], [0x35b, 0x35b], [0x363, 0x36f], [0x483, 0x487],
  [0x592, 0x595], [0x597, 0x599], [0x59c, 0x5a1], [0x5a8, 0x5a9], [0x5ab, 0x5ac], [0x5af, 0x5af],
  [0x5c4, 0x5c4], [0x610, 0x617], [0x657, 0x65b], [0x65d, 0x65e], [0x6d6, 0x6dc], [0x6df, 0x6e2],
  [0x6e4, 0x6e4], [0x6e7, 0x6e8], [0x6eb, 0x6ec], [0x730, 0x730], [0x732, 0x733], [0x735, 0x736],
  [0x73a, 0x73a], [0x73d, 0x73d], [0x73f, 0x741], [0x743, 0x743], [0x745, 0x745], [0x747, 0x747],
  [0x749, 0x74a], [0x7eb, 0x7f1], [0x7f3, 0x7f3], [0x816, 0x819], [0x81b, 0x823], [0x825, 0x827],
  [0x829, 0x82d], [0x951, 0x951], [0x953, 0x954], [0xf82, 0xf83], [0xf86, 0xf87], [0x135d, 0x135f],
  [0x17dd, 0x17dd], [0x193a, 0x193a], [0x1a17, 0x1a17], [0x1a75, 0x1a7c], [0x1b6b, 0x1b6b],
  [0x1b6d, 0x1b73], [0x1cd0, 0x1cd2], [0x1cda, 0x1cdb], [0x1ce0, 0x1ce0], [0x1dc0, 0x1dc1],
  [0x1dc3, 0x1dc9], [0x1dcb, 0x1dcc], [0x1dd1, 0x1de6], [0x1dfe, 0x1dfe], [0x20d0, 0x20d1],
  [0x20d4, 0x20d7], [0x20db, 0x20dc], [0x20e1, 0x20e1], [0x20e7, 0x20e7], [0x20e9, 0x20e9],
  [0x20f0, 0x20f0], [0x2cef, 0x2cf1], [0x2de0, 0x2dff], [0xa66f, 0xa66f], [0xa67c, 0xa67d],
  [0xa6f0, 0xa6f1], [0xa8e0, 0xa8f1], [0xaab0, 0xaab0], [0xaab2, 0xaab3], [0xaab7, 0xaab8],
  [0xaabe, 0xaabf], [0xaac1, 0xaac1], [0xfe20, 0xfe26], [0x10a0f, 0x10a0f], [0x10a38, 0x10a38],
  [0x1d185, 0x1d189], [0x1d1aa, 0x1d1ad], [0x1d242, 0x1d244],
];
/** Each mark's number: its place in the list, from 0. */
const MARK_NUMBERS: ReadonlyMap<number, number> = new Map(
  MARKS.flatMap(([from, to]) => Array.from({ length: to - from + 1 }, (_, i) => from + i)).map(
    (code, number) => [code, number],
  ),
);
const SPACE = Uint32Array.of(0x20);

/** xterm's colour encoding: the mode's bits, and a palette index or 24 bits of colour below them. */
const COLOUR_MODE = 0x3000000;
const COLOUR_RGB = 0x3000000;
/** xterm's flag for a cell with an `extended` object. */
const HAS_EXTENDED = 0x10000000;

/** What a placeholder cell says about its image, as the program printed it. */
export interface PlaceholderCell {
  /** The low 24 bits of the image ID, from the foreground colour. */
  readonly image: number;
  /** The placement ID, from the underline colour; 0 for any. */
  readonly placement: number;
  /** The row, the column and the image ID's high byte: as many of them as were printed. */
  readonly marks: readonly number[];
}

/** xterm's extended attributes of a cell; the buffer moves the object with the cell. */
interface Extended {
  underlineColor: number;
  underlineStyle: number;
  urlId: number;
  clone(): Extended;
}

interface Attributes {
  fg: number;
  bg: number;
  extended: Extended;
  clone(): Attributes;
}

interface InputHandler {
  print?: (data: Uint32Array, start: number, end: number) => void;
  _curAttrData?: Attributes;
  _activeBuffer?: object;
  saveCursor?: (params?: unknown) => boolean;
  restoreCursor?: (params?: unknown) => boolean;
  /** xterm sets the join state as it prints and clears it on anything else: a move, a colour. */
  _parser?: { precedingJoinState?: number };
}

/** The underline colour xterm keeps after `CSI 59 m`, its -1 cut to the colour's bits: no colour. */
const UNDERLINE_RESET = COLOUR_MODE | 0xffffff;

/** The ID a colour holds: its 24 bits, its palette index, or 0 for the default colour. */
function colourId(colour: number): number {
  const mode = colour & COLOUR_MODE;
  if (mode === 0) return 0;
  return mode === COLOUR_RGB ? colour & 0xffffff : colour & 0xff;
}

/** The placeholder cells of one terminal. */
export class ImagePlaceholders {
  private readonly cells = new WeakMap<object, PlaceholderCell>();
  /** The underline colour each screen's cursor was saved with. */
  private readonly saved = new WeakMap<object, number>();
  /** xterm's object since a restore, whose colour is another one's, and the colour it stands for. */
  private restored: { extended: Extended; underlineColor: number } | null = null;

  saveColour(screen: object, { extended }: Attributes): void {
    this.saved.set(screen, this.underlineColour(extended));
  }

  /** xterm restores a saved cursor's colours but not its underline colour, the placement ID here. */
  restoreColour(screen: object, { extended }: Attributes): void {
    this.restored = { extended, underlineColor: this.saved.get(screen) ?? 0 };
  }

  /** Any later colour or style gives xterm's attributes another object. */
  private underlineColour(extended: Extended): number {
    return this.restored?.extended === extended ? this.restored.underlineColor : extended.underlineColor;
  }

  /** What a cell read from xterm's buffer says, or undefined when it isn't a placeholder. */
  read(cell: object): PlaceholderCell | undefined {
    const { bg, extended } = cell as { bg?: number; extended?: object };
    // A cell keeps an old object after it is overwritten; the flag says whether it still counts.
    if (bg === undefined || (bg & HAS_EXTENDED) === 0 || extended === undefined) return undefined;
    return this.cells.get(extended);
  }

  /** `attributes` for one placeholder cell, with an `extended` object of its own. */
  mark(attributes: Attributes, marks: readonly number[]): Attributes {
    const underlineColor = this.underlineColour(attributes.extended);
    const own = attributes.clone();
    own.extended = attributes.extended.clone();
    if ((own.bg & HAS_EXTENDED) === 0) {
      // Left over from other text; the flag set below would show it.
      own.extended.underlineStyle = 0;
      own.extended.urlId = 0;
    }
    own.bg |= HAS_EXTENDED;
    this.cells.set(own.extended, {
      image: colourId(attributes.fg),
      placement: underlineColor === UNDERLINE_RESET ? 0 : colourId(underlineColor),
      marks,
    });
    return own;
  }
}

/**
 * Prints image placeholder cells as spaces and keeps what they say (#441). Programs that preview
 * images in Ghostty, as Claude Code does, print U+10EEEE with combining marks where the image goes;
 * `ImageLayer` draws it there. A cell without its image stays blank, not a missing glyph. Each
 * keeps its one-cell width, and copying gives spaces. What a cell says is kept by the object xterm
 * stores beside it, as xterm's own image addon does, so it moves with the cell as the screen
 * scrolls, reflows and is overwritten.
 *
 * It wraps the step xterm's parser calls with the decoded characters it is about to print, so a
 * hyperlink's URL, a title or a malformed sequence never comes here. xterm has no public hook
 * there: this reads private fields of the exact version package.json pins, and xtermAdapter's
 * tests fail if an upgrade moves them. Without them the glyphs show, or the cells stay blank, and
 * nothing else changes.
 */
export function keepImagePlaceholders(terminal: Terminal): ImagePlaceholders {
  const placeholders = new ImagePlaceholders();
  const handler = (terminal as unknown as { _core?: { _inputHandler?: InputHandler } })._core
    ?._inputHandler;
  const print = handler?.print;
  const parser = handler?._parser;
  if (handler === undefined || typeof print !== 'function' || parser === undefined) return placeholders;
  for (const [name, note] of [['saveCursor', 'saveColour'], ['restoreCursor', 'restoreColour']] as const) {
    const run = handler[name];
    if (run === undefined) continue;
    handler[name] = (params) => {
      const done = run.call(handler, params);
      const { _activeBuffer: screen, _curAttrData: attributes } = handler;
      if (screen !== undefined && attributes !== undefined) placeholders[note](screen, attributes);
      return done;
    };
  }
  /** The last placeholder's marks, which may still come in a later call; null after anything else. */
  let marks: number[] | null = null;
  handler.print = (data, start, end) => {
    // As in xterm, a mark joins the cell before it only if nothing came between them.
    if (!parser.precedingJoinState) marks = null;
    let from = start;
    for (let i = start; i < end; i += 1) {
      const code = data[i] ?? 0;
      if (code === PLACEHOLDER) {
        if (i > from) print.call(handler, data, from, i);
        from = i + 1;
        marks = [];
        const attributes = handler._curAttrData;
        if (attributes !== undefined) handler._curAttrData = placeholders.mark(attributes, marks);
        print.call(handler, SPACE, 0, 1);
        if (attributes !== undefined) handler._curAttrData = attributes;
      } else if (marks !== null) {
        const number: number | undefined = marks.length < MAX_MARKS ? MARK_NUMBERS.get(code) : undefined;
        if (number === undefined) {
          marks = null;
          continue;
        }
        marks.push(number);
        from = i + 1;
      }
    }
    // With no characters left, this only marks the row as changed: a mark may have come in a later
    // write than its cell, after the cell was drawn.
    print.call(handler, data, from, end);
  };
  return placeholders;
}
