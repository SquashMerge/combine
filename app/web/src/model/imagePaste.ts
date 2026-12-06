import { ModelError } from './ids';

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

/** How long Ctrl+V waits for the clipboard check before it sends the key's own ^V. */
export const CONTROL_V_CHECK_TIMEOUT_MS = 500;

/**
 * What Ctrl+V found on the client's clipboard, read natively by the app (`read_clipboard_image`):
 * an image and no text, its size alone when it is over `MAX_IMAGE_PASTE_BYTES`, or `none` (text,
 * no image, or a clipboard the app couldn't read), which sends ^V.
 */
export type ClipboardImageRead =
  | { kind: 'none' }
  | { kind: 'image'; type: string; bytes: Uint8Array<ArrayBuffer> }
  | { kind: 'tooLarge'; type: string; size: number };

const REPLY_NONE = 0;
const REPLY_IMAGE = 1;
const REPLY_TOO_LARGE = 2;

/**
 * Reads `read_clipboard_image`'s raw reply: a tag byte (0 none, 1 image, 2 too large), then for an
 * image or a too-large one a length byte and that many bytes of its MIME type, then the image's
 * bytes, or its size as a big-endian u64.
 */
export function parseClipboardImageReply(reply: Uint8Array): ClipboardImageRead {
  const tag = reply[0];
  if (tag === REPLY_NONE && reply.length === 1) return { kind: 'none' };
  if (tag !== REPLY_IMAGE && tag !== REPLY_TOO_LARGE) {
    throw new ModelError(`clipboard reply has an unknown tag or length (${reply.length} bytes)`);
  }
  const typeLength = reply[1];
  if (typeLength === undefined || reply.length < 2 + typeLength) {
    throw new ModelError('clipboard reply is shorter than its type');
  }
  const typeBytes = reply.subarray(2, 2 + typeLength);
  if (typeBytes.some((byte) => byte < 0x21 || byte > 0x7e)) {
    throw new ModelError('clipboard reply type is not printable ASCII');
  }
  const type = String.fromCharCode(...typeBytes);
  const rest = reply.subarray(2 + typeLength);
  if (tag === REPLY_IMAGE) return { kind: 'image', type, bytes: rest.slice() };
  if (rest.length !== 8) throw new ModelError('clipboard reply size is not 8 bytes');
  const size = new DataView(rest.buffer, rest.byteOffset, 8).getBigUint64(0, false);
  return { kind: 'tooLarge', type, size: Number(size) };
}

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

/** The refusal of an image over the cap that was never read, known only by its size. */
export function oversizeRefusal(size: number): ImageRefusal {
  return { refused: sizeNotice(size) };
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
