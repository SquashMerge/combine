import { beforeEach, describe, expect, it, vi } from 'vitest';

// DOMPurify reports itself unsupported when the environment lacks what it needs to sanitize.
const purifier = vi.hoisted(() => ({
  isSupported: false,
  addHook: () => {},
  sanitize: vi.fn<() => DocumentFragment | null>(),
}));

vi.mock('dompurify', () => ({ default: () => purifier }));

const { sanitize } = await import('../../src/renderers/sanitize/sanitize');
const { renderMarkdown } = await import('../../src/renderers/markdown/render');

beforeEach(() => {
  purifier.isSupported = false;
  purifier.sanitize.mockReset();
});

describe('a sanitizer DOMPurify reports unsupported', () => {
  it('throws rather than return unsanitized markup', () => {
    expect(() => sanitize('<p>x</p>', 'html')).toThrow('The sanitizer is not available.');
    expect(() => sanitize('<svg></svg>', 'svg')).toThrow('The sanitizer is not available.');
    expect(purifier.sanitize).not.toHaveBeenCalled();
  });

  it('turns into a failed render, with nothing drawn', async () => {
    const outcome = await renderMarkdown('# title');
    expect(outcome).toStrictEqual({
      ok: false,
      error: { message: 'The sanitizer is not available.' },
    });
  });
});

it('fails the render without returning markup when DOMPurify returns null', async () => {
  purifier.isSupported = true;
  purifier.sanitize.mockReturnValueOnce(null);

  const outcome = await renderMarkdown('# title');
  expect(outcome).toStrictEqual({
    ok: false,
    error: { message: 'The sanitizer could not process the markup.' },
  });
});
