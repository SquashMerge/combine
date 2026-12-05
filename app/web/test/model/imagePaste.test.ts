import { describe, expect, it, vi } from 'vitest';
import { MAX_IMAGE_PASTE_BYTES, prepareImagePaste } from '../../src/model/imagePaste';

const unused = (): Promise<Blob> => Promise.reject(new Error('unused'));

function blob(size: number, type: string): Blob {
  return new Blob([new Uint8Array(size)], { type });
}

describe('prepareImagePaste', () => {
  it('passes PNG and JPEG through', async () => {
    const convert = vi.fn(unused);
    expect(await prepareImagePaste(blob(3, 'image/png'), convert)).toEqual({
      format: 'png',
      bytes: new Uint8Array(3),
    });
    expect(await prepareImagePaste(blob(3, 'image/jpeg'), convert)).toEqual({
      format: 'jpeg',
      bytes: new Uint8Array(3),
    });
    expect(convert).not.toHaveBeenCalled();
  });

  it('converts TIFF to PNG', async () => {
    const convert = vi.fn(async () => blob(5, 'image/png'));
    expect(await prepareImagePaste(blob(9, 'image/tiff'), convert)).toEqual({
      format: 'png',
      bytes: new Uint8Array(5),
    });
  });

  it('refuses an image the converter rejects', async () => {
    expect(await prepareImagePaste(blob(9, 'image/tiff'), unused)).toEqual({
      refused:
        "Can't paste this image: image/tiff isn't PNG or JPEG, and it couldn't be converted.",
    });
    expect(await prepareImagePaste(blob(9, ''), unused)).toEqual({
      refused: "Can't paste this image: its type isn't PNG or JPEG, and it couldn't be converted.",
    });
  });

  it('refuses over the cap from the blob size without reading it', async () => {
    const big = blob(MAX_IMAGE_PASTE_BYTES + 1, 'image/png');
    const read = vi.spyOn(big, 'arrayBuffer');
    expect(await prepareImagePaste(big, unused)).toEqual({
      refused: "Can't paste this image: it's 8.0 MB; the limit is 8 MB.",
    });
    expect(read).not.toHaveBeenCalled();
  });

  it('accepts exactly the cap', async () => {
    const result = await prepareImagePaste(blob(MAX_IMAGE_PASTE_BYTES, 'image/png'), unused);
    expect('format' in result).toBe(true);
  });

  it('refuses an empty image and a converted one over the cap', async () => {
    expect(await prepareImagePaste(blob(0, 'image/png'), unused)).toEqual({
      refused: "Can't paste this image: it's empty.",
    });
    const huge = await prepareImagePaste(blob(1, 'image/tiff'), async () =>
      blob(MAX_IMAGE_PASTE_BYTES + 1, 'image/png'),
    );
    expect('refused' in huge).toBe(true);
  });
});
