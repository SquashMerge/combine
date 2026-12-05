/** The formats the host accepts for a pasted image. */
export type ImageFormat = 'png' | 'jpeg';

/** The most bytes of one pasted image: the host's own cap. */
export const MAX_IMAGE_PASTE_BYTES = 8_000_000;

/**
 * The most pixels an image may have to be converted: 50 megapixels, more than an 8K screenshot
 * (7680 × 4320 is 33.2). The converter refuses anything larger before it makes a canvas.
 */
export const MAX_IMAGE_PASTE_PIXELS = 50_000_000;

/** How long an image paste may take, from the send, upload included, to the reply. */
export const IMAGE_PASTE_WAIT_TIMEOUT_MS = 60_000;

/** How long a paste notice stays before it clears. */
export const PASTE_NOTICE_MS = 10_000;

export type PreparedImage = { format: ImageFormat; bytes: Uint8Array };
export type ImageRefusal = { refused: string };

/** A converter's refusal whose message is the paste notice, shown as it is. */
export class ImageRefusedError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'ImageRefusedError';
  }
}

const MEGABYTE = 1_000_000;
const EMPTY = "Can't paste this image: it's empty.";

function sizeNotice(size: number): string {
  return `Can't paste this image: it's ${(size / MEGABYTE).toFixed(1)} MB; the limit is 8 MB.`;
}

/**
 * Picks the wire format, converting anything but PNG and JPEG. The size is checked from the
 * clipboard's blob before anything is decoded or read, from the converted blob before it is
 * read, and again on the bytes.
 */
export async function prepareImagePaste(
  blob: Blob,
  convert: (image: Blob) => Promise<Blob>,
): Promise<PreparedImage | ImageRefusal> {
  if (blob.size === 0) return { refused: EMPTY };
  if (blob.size > MAX_IMAGE_PASTE_BYTES) return { refused: sizeNotice(blob.size) };
  let source = blob;
  let format: ImageFormat;
  if (blob.type === 'image/png') {
    format = 'png';
  } else if (blob.type === 'image/jpeg') {
    format = 'jpeg';
  } else {
    try {
      source = await convert(blob);
      format = 'png';
    } catch (cause) {
      if (cause instanceof ImageRefusedError) return { refused: cause.message };
      return {
        refused: `Can't paste this image: ${blob.type || 'its type'} isn't PNG or JPEG, and it couldn't be converted.`,
      };
    }
    if (source.size > MAX_IMAGE_PASTE_BYTES) return { refused: sizeNotice(source.size) };
  }
  const bytes = new Uint8Array(await source.arrayBuffer());
  if (bytes.length === 0) return { refused: EMPTY };
  if (bytes.length > MAX_IMAGE_PASTE_BYTES) return { refused: sizeNotice(bytes.length) };
  return { format, bytes };
}
