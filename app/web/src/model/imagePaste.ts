/** The formats the host accepts for a pasted image. */
export type ImageFormat = 'png' | 'jpeg';

/** The most bytes of one pasted image: the host's own cap. */
export const MAX_IMAGE_PASTE_BYTES = 8_000_000;

/** How long an image paste's reply may take. */
export const IMAGE_PASTE_WAIT_TIMEOUT_MS = 60_000;

/** How long a paste notice stays before it clears. */
export const PASTE_NOTICE_MS = 10_000;

export type PreparedImage = { format: ImageFormat; bytes: Uint8Array };
export type ImageRefusal = { refused: string };

const MEGABYTE = 1_000_000;

function sizeNotice(size: number): string {
  return `Can't paste this image: it's ${(size / MEGABYTE).toFixed(1)} MB; the limit is 8 MB.`;
}

/**
 * Picks the wire format, converting anything but PNG and JPEG, and checks the size before the
 * bytes are read and again once they are.
 */
export async function prepareImagePaste(
  blob: Blob,
  convert: (image: Blob) => Promise<Blob>,
): Promise<PreparedImage | ImageRefusal> {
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
    } catch {
      return {
        refused: `Can't paste this image: ${blob.type || 'its type'} isn't PNG or JPEG, and it couldn't be converted.`,
      };
    }
  }
  if (source === blob && blob.size > MAX_IMAGE_PASTE_BYTES) return { refused: sizeNotice(blob.size) };
  const bytes = new Uint8Array(await source.arrayBuffer());
  if (bytes.length === 0) return { refused: "Can't paste this image: it's empty." };
  if (bytes.length > MAX_IMAGE_PASTE_BYTES) return { refused: sizeNotice(bytes.length) };
  return { format, bytes };
}
