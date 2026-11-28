import { describe, expect, it, vi } from 'vitest';

// DOMPurify reports itself unsupported when the environment lacks what it needs to sanitize.
const purifier = vi.hoisted(() => ({
  isSupported: false,
  addHook: () => {},
  sanitize: (() => {
    throw new Error('sanitize ran on an unsupported purifier');
  }) as (markup: string) => never,
}));

vi.mock('dompurify', () => ({ default: () => purifier }));

const { sanitize } = await import('../../src/renderers/sanitize/sanitize');
const { renderMarkdown } = await import('../../src/renderers/markdown/render');

describe('a sanitizer DOMPurify reports unsupported', () => {
  it('throws rather than return unsanitized markup', () => {
    const sanitizeSpy = vi.spyOn(purifier, 'sanitize');
    expect(() => sanitize('<p>x</p>', 'html')).toThrow('The sanitizer is not available.');
    expect(() => sanitize('<svg></svg>', 'svg')).toThrow('The sanitizer is not available.');
    expect(sanitizeSpy).not.toHaveBeenCalled();
  });

  it('turns into a failed render, with nothing drawn', async () => {
    const outcome = await renderMarkdown('# title');
    expect(outcome).toStrictEqual({
      ok: false,
      error: { message: 'The sanitizer is not available.' },
    });
  });
});
