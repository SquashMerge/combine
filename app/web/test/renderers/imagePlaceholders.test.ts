import { expect, it } from 'vitest';
import { ImagePlaceholderBlanker } from '../../src/renderers/terminal/imagePlaceholders';

const CELL = '\u{10eeee}';
const encode = (text: string) => new TextEncoder().encode(text);
const run = (...writes: Uint8Array[]) => {
  const blanker = new ImagePlaceholderBlanker();
  return new TextDecoder().decode(Uint8Array.from(writes.flatMap((bytes) => Array.from(blanker.blank(bytes)))));
};

it('turns each placeholder and its marks into one space', () => {
  const row = `│\x1b[38;5;42m${CELL}\u0305\u0305${CELL}\u0305\u030d\u030e${CELL}\x1b[0m│`;
  expect(run(encode(row))).toBe('│\x1b[38;5;42m   \x1b[0m│');
});

it('gives the same result wherever the output is split', () => {
  const text = `a${CELL}\u0305\u{1d185}${CELL}é\u0301│${CELL}`;
  const bytes = encode(text);
  for (let at = 0; at <= bytes.length; at += 1) {
    expect(run(bytes.subarray(0, at), bytes.subarray(at))).toBe('a  é\u0301│ ');
  }
  expect(run(...Array.from(bytes, (byte) => Uint8Array.of(byte)))).toBe('a  é\u0301│ ');
});

it('keeps other output byte for byte', () => {
  const plain = encode('e\u0301 \u{10ffff} \u{10eeed} 日本 🙂');
  expect(run(plain)).toBe(new TextDecoder().decode(plain));
  const broken = Uint8Array.of(0xf4, 0x8e, 0x18, 0x1b, 0x5b, 0x21, 0x70, 0xf4, 0x41);
  const blanker = new ImagePlaceholderBlanker();
  expect(Array.from(blanker.blank(broken))).toEqual(Array.from(broken));
  const ascii = encode('plain');
  expect(blanker.blank(ascii)).toBe(ascii);
});

it('drops at most three marks per placeholder', () => {
  expect(run(encode(`${CELL}\u0305\u0305\u0305\u0305`))).toBe(' \u0305');
});

it('leaves control strings alone, however they are split', () => {
  const strings = [
    `\x1b]8;;https://example.com/${CELL}\u0305\x07`,
    `\x1b]8;;https://example.com/${CELL}\x1b\\`,
    `\x1b]2;${CELL}\u009c`,
    `\u009d2;${CELL}\x1b\\`,
    `\x1bP1$r\x07${CELL}\x1b\\`,
    `\x1b_G${CELL}\x07${CELL}\x1b\\`,
    `\x1b\n]2;${CELL}\x07`,
    `\x1b]2;${CELL}\x18`,
  ];
  for (const string of strings) {
    const bytes = encode(`${CELL}\u0305${string}${CELL}\u0305|`);
    const expected = ` ${string} |`;
    expect(run(...Array.from(bytes, (byte) => Uint8Array.of(byte)))).toBe(expected);
    for (let at = 0; at <= bytes.length; at += 1) {
      expect(run(bytes.subarray(0, at), bytes.subarray(at))).toBe(expected);
    }
  }
});

it('blanks cells after ordinary escapes', () => {
  expect(run(encode(`\x1b[1m${CELL}\x1b(B${CELL}\x1b7${CELL}\u0085${CELL}`))).toBe('\x1b[1m \x1b(B \x1b7 \u0085 ');
});

it('keeps a mark the protocol does not use', () => {
  for (const mark of ['\u0903', '\ufe0f', '\u0301']) expect(run(encode(`${CELL}${mark}|`))).toBe(` ${mark}|`);
});
