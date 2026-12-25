import { expect, it, vi } from 'vitest';
import { MarkdownDrawing } from '../../src/panels/drawing';

function drawing(text: string): MarkdownDrawing {
  const root = document.createElement('div');
  root.append(document.createElement('p'));
  root.firstElementChild!.append(text);
  return new MarkdownDrawing(root, [], null, '');
}

it('a character is a whole one, the next that is drawn, or else the last', () => {
  const drawn = drawing('a \u{1f389} b\u{1f680}');
  const at = (i: number) => String(drawn.character(i));
  expect([0, 1, 2, 3, 4, 5, 6, 7].map(at)).toEqual(['a', '\u{1f389}', '\u{1f389}', '\u{1f389}', 'b', 'b', '\u{1f680}', '\u{1f680}']);
  // Past the last one.
  expect([8, 99].map(at)).toEqual(['\u{1f680}', '\u{1f680}']);
  expect(drawing('').character(0)).toBeNull();
});

it('looking one up copies no text', () => {
  const drawn = drawing('word '.repeat(1_000));
  expect(String(drawn.character(4))).toBe('w');
  const slice = vi.spyOn(String.prototype, 'slice');
  drawn.character(4);
  drawn.character(4_999);
  expect(slice).not.toHaveBeenCalled();
  slice.mockRestore();
});
