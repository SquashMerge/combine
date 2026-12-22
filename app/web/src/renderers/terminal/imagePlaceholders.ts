/** UTF-8 for U+10EEEE, the kitty graphics protocol's placeholder cell. */
const PLACEHOLDER = [0xf4, 0x8e, 0xbb, 0xae];
/** The row, column and image ID marks a placeholder can carry. */
const MAX_MARKS = 3;
const SPACE = 0x20;

const decoder = new TextDecoder();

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
 * the image, so the cells would show as missing glyphs. Each keeps its one-cell width. A character
 * split between writes is held until its next bytes arrive; xterm would hold it too.
 */
export class ImagePlaceholderBlanker {
  private held: number[] = [];
  /** How many more marks belong to the last placeholder. */
  private marks = 0;

  blank(bytes: Uint8Array): Uint8Array {
    if (this.held.length === 0 && this.marks === 0 && !bytes.includes(0xf4)) return bytes;
    const input = this.held.length === 0 ? bytes : Uint8Array.from([...this.held, ...bytes]);
    this.held = [];
    const output = new Uint8Array(input.length);
    let length = 0;
    let i = 0;
    while (i < input.length) {
      const lead = input[i] ?? 0;
      if (lead === PLACEHOLDER[0] || (this.marks > 0 && sequenceLength(lead) > 0)) {
        const size = sequenceLength(lead);
        const character = input.subarray(i, i + size);
        if (character.length < size && character.every((byte, at) => at === 0 || (byte & 0xc0) === 0x80)) {
          this.held = Array.from(character);
          break;
        }
        if (PLACEHOLDER.every((byte, at) => character[at] === byte)) {
          output[length++] = SPACE;
          this.marks = MAX_MARKS;
          i += size;
          continue;
        }
        if (this.marks > 0 && /^\p{M}$/u.test(decoder.decode(character))) {
          this.marks -= 1;
          i += size;
          continue;
        }
      }
      this.marks = 0;
      output[length++] = lead;
      i += 1;
    }
    return output.subarray(0, length);
  }
}
