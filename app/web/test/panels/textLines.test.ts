// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { lineStarts, SeenText } from '../../src/panels/textLines';

describe('lineStarts', () => {
  const [line, width] = [18, 5];
  afterEach(() => { vi.restoreAllMocks(); Reflect.deleteProperty(Range.prototype, 'getClientRects'); });

  it('finds where each line begins, and leaves nothing behind', () => {
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return Math.max(1, Math.ceil(this.textContent!.length / width)) * line;
    });
    Object.defineProperty(Range.prototype, 'getClientRects', { configurable: true, value: function (this: Range) {
      const top = Math.floor(this.startOffset / width) * line;
      // A character that begins a line may have an empty place at the end of the one before.
      return [new DOMRect(40, Math.max(0, top - line), 0, line), new DOMRect(0, top, 8, line)];
    } });
    const field = document.createElement('textarea');
    document.body.append(field);
    const of = (text: string) => { field.value = text; return lineStarts(field, line); };
    expect(of('')).toEqual([0]);
    expect(of('ab\n\ncd\n')).toEqual([0, 3, 4, 7]);
    expect(of('0123456789AB\nxyzuvw')).toEqual([0, 5, 10, 13, 18]);
    expect(document.body.children).toHaveLength(1);
    field.remove();
  });
});

describe('SeenText', () => {
  it('keeps what was in sight while the text around it changes, and nothing that comes anew', () => {
    const seen = new SeenText('one two three');
    seen.shows(0, 4);
    expect(seen.whole).toBe(false);
    // What wasn't in sight goes.
    seen.becomes('one ');
    expect(seen.whole).toBe(true);
    seen.becomes('one two three');
    expect(seen.whole).toBe(false);
    seen.shows(8, 13);
    seen.becomes('one two and three');
    seen.shows(4, 8);
    expect(seen.whole).toBe(false);
    seen.shows(8, 12);
    expect(seen.whole).toBe(true);
    seen.becomes('why');
    expect(seen.whole).toBe(false);
    seen.shows(0, 3);
    seen.becomes('');
    expect(seen.whole).toBe(true);
    seen.becomes('one two three');
    expect(seen.whole).toBe(false);
  });
});
