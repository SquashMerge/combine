/** UTF-8 for U+10EEEE, the kitty graphics protocol's placeholder cell. */
const PLACEHOLDER = [0xf4, 0x8e, 0xbb, 0xae];
/** The row, column and image ID marks a placeholder can carry. */
const MAX_MARKS = 3;
/** The protocol's own marks, as inclusive ranges (kitty's `rowcolumn-diacritics.txt`). */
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
const SPACE = 0x20;
const ESC = 0x1b;
const CAN = 0x18;
const SUB = 0x1a;
const BEL = 0x07;
const DEL = 0x7f;
/** After ESC: DCS, SOS, OSC, PM and APC. Their UTF-8 C1 forms are C2 and this plus 0x40. */
const STRING_STARTS = [0x50, 0x58, 0x5d, 0x5e, 0x5f];
const OSC = 0x5d;

const decoder = new TextDecoder();

function isMark(character: Uint8Array): boolean {
  const code = decoder.decode(character).codePointAt(0) ?? 0;
  return MARKS.some(([from, to]) => code >= from && code <= to);
}

/** The length of the UTF-8 character `lead` starts, or 0 when it starts no multi-byte one. */
function sequenceLength(lead: number): number {
  if (lead >= 0xc2 && lead <= 0xdf) return 2;
  if (lead >= 0xe0 && lead <= 0xef) return 3;
  if (lead >= 0xf0 && lead <= 0xf4) return 4;
  return 0;
}

/**
 * Turns image placeholder cells into spaces (#441). Programs that preview images in Ghostty, as
 * Claude Code does, write U+10EEEE with combining marks where the image goes. xterm.js can't draw
 * the image, so the cells would show as missing glyphs. Each keeps its one-cell width. Only
 * displayed text changes: control strings (a hyperlink's URL, a title, image data) begin and end
 * where xterm's parser says and pass unchanged. A character split between writes is held until
 * its next bytes arrive; xterm would hold it too.
 */
export class ImagePlaceholderBlanker {
  private held: number[] = [];
  /** How many more marks belong to the last placeholder. */
  private marks = 0;
  /** The control string the output is inside, by its byte after ESC, or 0. */
  private string = 0;
  /** ESC or C2 when the next byte completes a control with it, else 0. */
  private lead = 0;

  blank(bytes: Uint8Array): Uint8Array {
    if (this.held.length === 0 && this.marks === 0 && !bytes.includes(0xf4)) {
      for (const byte of bytes) this.track(byte);
      return bytes;
    }
    const input = this.held.length === 0 ? bytes : Uint8Array.from([...this.held, ...bytes]);
    this.held = [];
    const output = new Uint8Array(input.length);
    let length = 0;
    let i = 0;
    while (i < input.length) {
      const lead = input[i] ?? 0;
      if (this.string === 0 && (lead === PLACEHOLDER[0] || (this.marks > 0 && sequenceLength(lead) > 0))) {
        const size = sequenceLength(lead);
        const character = input.subarray(i, i + size);
        if (character.length < size && character.every((byte, at) => at === 0 || (byte & 0xc0) === 0x80)) {
          this.held = Array.from(character);
          break;
        }
        if (PLACEHOLDER.every((byte, at) => character[at] === byte)) {
          output[length++] = SPACE;
          this.marks = MAX_MARKS;
          this.lead = 0;
          i += size;
          continue;
        }
        if (this.marks > 0 && isMark(character)) {
          this.marks -= 1;
          i += size;
          continue;
        }
      }
      this.marks = 0;
      this.track(lead);
      output[length++] = lead;
      i += 1;
    }
    return output.subarray(0, length);
  }

  /** Follows control strings as xterm's parser does. */
  private track(byte: number): void {
    const lead = this.lead;
    if (byte === ESC || byte === CAN || byte === SUB) {
      this.string = 0;
      this.lead = byte === ESC ? ESC : 0;
    } else if (lead === 0xc2 && byte >= 0x80 && byte <= 0x9f) {
      // Every C1 control ends a string; five of them start one.
      this.string = STRING_STARTS.includes(byte - 0x40) ? byte - 0x40 : 0;
      this.lead = 0;
    } else if (lead === ESC && (byte < 0x20 || byte === DEL)) {
      // xterm runs or ignores these and stays in the escape sequence.
    } else {
      if (lead === ESC && STRING_STARTS.includes(byte)) this.string = byte;
      else if (byte === BEL && this.string === OSC) this.string = 0;
      this.lead = byte === 0xc2 ? 0xc2 : 0;
    }
  }
}
