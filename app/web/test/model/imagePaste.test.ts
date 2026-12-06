import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { ModelError } from '../../src/model/ids';
import {
  ImageRefusedError,
  MAX_IMAGE_PASTE_BYTES,
  oversizeRefusal,
  parseClipboardImageReply,
  prepareImagePaste,
} from '../../src/model/imagePaste';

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

  it('refuses an oversized source before converting it', async () => {
    const big = blob(MAX_IMAGE_PASTE_BYTES + 1, 'image/tiff');
    const convert = vi.fn(async () => blob(5, 'image/png'));
    const read = vi.spyOn(big, 'arrayBuffer');
    expect(await prepareImagePaste(big, convert)).toEqual({
      refused: "Can't paste this image: it's 8.0 MB; the limit is 8 MB.",
    });
    expect(convert).not.toHaveBeenCalled();
    expect(read).not.toHaveBeenCalled();
  });

  it('refuses a converted image over the cap without reading it', async () => {
    const converted = blob(MAX_IMAGE_PASTE_BYTES + 1, 'image/png');
    const read = vi.spyOn(converted, 'arrayBuffer');
    expect(await prepareImagePaste(blob(1, 'image/tiff'), async () => converted)).toEqual({
      refused: "Can't paste this image: it's 8.0 MB; the limit is 8 MB.",
    });
    expect(read).not.toHaveBeenCalled();
  });

  it('refuses an empty source before converting it', async () => {
    const convert = vi.fn(async () => blob(5, 'image/png'));
    expect(await prepareImagePaste(blob(0, 'image/tiff'), convert)).toEqual({
      refused: "Can't paste this image: it's empty.",
    });
    expect(convert).not.toHaveBeenCalled();
  });

  it("shows a converter's own refusal", async () => {
    const refusal = "Can't paste this image: it's 10000 × 6000 pixels; the limit is 50 megapixels.";
    expect(
      await prepareImagePaste(blob(9, 'image/tiff'), () =>
        Promise.reject(new ImageRefusedError(refusal)),
      ),
    ).toEqual({ refused: refusal });
  });
});

describe('parseClipboardImageReply', () => {
  const fixture = JSON.parse(
    readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'clipboard-image-reply.json'), 'utf8'),
  ) as {
    cases: Array<{
      name: string;
      read: { kind: string; type?: string; bytes?: number[]; size?: number };
      reply: number[];
    }>;
  };

  it('reads every reply in the fixture the Rust side encodes', () => {
    expect(fixture.cases.length).toBeGreaterThanOrEqual(3);
    for (const { name, read, reply } of fixture.cases) {
      const expected =
        read.kind === 'image' ? { ...read, bytes: new Uint8Array(read.bytes ?? []) } : read;
      expect(parseClipboardImageReply(new Uint8Array(reply)), name).toEqual(expected);
    }
  });

  it("copies an image's bytes out of the reply", () => {
    const reply = new Uint8Array([1, 9, ...new TextEncoder().encode('image/png'), 7, 8]);
    const read = parseClipboardImageReply(reply);
    reply[11] = 0;
    expect(read).toEqual({ kind: 'image', type: 'image/png', bytes: new Uint8Array([7, 8]) });
  });

  it('refuses a malformed reply', () => {
    const png = [...new TextEncoder().encode('image/png')];
    for (const reply of [
      [],
      [0, 0],
      [3],
      [1],
      [1, 9, 105, 109],
      [1, 3, 0x20, 0x41, 0x42],
      [2, 9, ...png],
      [2, 9, ...png, 0, 0, 0, 0, 0, 0, 0, 1, 0],
    ]) {
      expect(() => parseClipboardImageReply(new Uint8Array(reply)), JSON.stringify(reply)).toThrow(
        ModelError,
      );
    }
  });
});

describe('oversizeRefusal', () => {
  it('is the size notice of a pasted image over the cap', async () => {
    const pasted = await prepareImagePaste(blob(MAX_IMAGE_PASTE_BYTES + 1, 'image/png'), unused);
    expect(oversizeRefusal(MAX_IMAGE_PASTE_BYTES + 1)).toEqual(pasted);
    expect(oversizeRefusal(12_340_000)).toEqual({
      refused: "Can't paste this image: it's 12.3 MB; the limit is 8 MB.",
    });
  });
});
