import type { Terminal } from '@xterm/xterm';

/** The kitty graphics protocol's placeholder cell. */
const PLACEHOLDER = 0x10eeee;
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

const isMark = (code: number): boolean => MARKS.some(([from, to]) => code >= from && code <= to);

interface InputHandler {
  print?: (data: Uint32Array, start: number, end: number) => void;
  /** xterm sets the join state as it prints and clears it on anything else: a move, a colour. */
  _parser?: { precedingJoinState?: number };
}

/**
 * Shows image placeholder cells as spaces (#441). Programs that preview images in Ghostty, as
 * Claude Code does, print U+10EEEE with combining marks where the image goes. xterm.js can't draw
 * the image, so the cells would show as missing glyphs. Each keeps its one-cell width.
 *
 * It wraps the step xterm's parser calls with the decoded characters it is about to print, so a
 * hyperlink's URL, a title or a malformed sequence never comes here. xterm has no public hook
 * there: this reads private fields of the exact version package.json pins, and xtermAdapter's
 * tests fail if an upgrade moves them. Without them the glyphs show and nothing else changes.
 */
export function blankImagePlaceholders(terminal: Terminal): void {
  const handler = (terminal as unknown as { _core?: { _inputHandler?: InputHandler } })._core
    ?._inputHandler;
  const print = handler?.print;
  const parser = handler?._parser;
  if (handler === undefined || typeof print !== 'function' || parser === undefined) return;
  /** How many more marks belong to the last placeholder, which may be in an earlier call. */
  let marks = 0;
  handler.print = (data, start, end) => {
    // As in xterm, a mark joins the cell before it only if nothing came between them.
    if (!parser.precedingJoinState) marks = 0;
    // The kept characters move down in place: the parser never reads a printed range again.
    let kept = start;
    for (let i = start; i < end; i += 1) {
      const code = data[i] ?? 0;
      if (code === PLACEHOLDER) {
        data[kept++] = SPACE;
        marks = MAX_MARKS;
      } else if (marks > 0 && isMark(code)) {
        marks -= 1;
      } else {
        marks = 0;
        data[kept++] = code;
      }
    }
    if (kept > start) print.call(handler, data, start, kept);
  };
}
