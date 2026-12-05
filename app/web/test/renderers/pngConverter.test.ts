import { afterEach, describe, expect, it, vi } from 'vitest';
import { ImageRefusedError, MAX_IMAGE_PASTE_PIXELS } from '../../src/model/imagePaste';
import { convertToPng } from '../../src/renderers/terminal/pngConverter';

function decodesTo(width: number, height: number) {
  const close = vi.fn();
  vi.stubGlobal(
    'createImageBitmap',
    vi.fn(async () => ({ width, height, close })),
  );
  return close;
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('convertToPng', () => {
  it('refuses an image over the pixel budget before it makes a canvas', async () => {
    const close = decodesTo(10_000, 6_000);
    const create = vi.spyOn(document, 'createElement');
    const failure: unknown = await convertToPng(new Blob([new Uint8Array(4)], { type: 'image/tiff' })).catch(
      (e: unknown) => e,
    );
    expect(failure).toBeInstanceOf(ImageRefusedError);
    expect(failure).toMatchObject({
      message: "Can't paste this image: it's 10000 × 6000 pixels; the limit is 50 megapixels.",
    });
    expect(create).not.toHaveBeenCalledWith('canvas');
    expect(close).toHaveBeenCalled();
  });

  it('the budget is 50 megapixels', () => {
    expect(MAX_IMAGE_PASTE_PIXELS).toBe(50_000_000);
  });

  it('an image at the budget reaches the canvas', async () => {
    decodesTo(10_000, 5_000);
    const create = vi.spyOn(document, 'createElement');
    // jsdom has no 2d context, so the conversion fails after the canvas is made.
    await convertToPng(new Blob([new Uint8Array(4)], { type: 'image/tiff' })).catch(() => undefined);
    expect(create).toHaveBeenCalledWith('canvas');
  });
});
