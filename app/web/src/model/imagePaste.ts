/** The formats the host accepts for a pasted image. */
export type ImageFormat = 'png' | 'jpeg';

/** The most bytes of one pasted image: the host's own cap. */
export const MAX_IMAGE_PASTE_BYTES = 8_000_000;

/** How long an image paste's reply may take. */
export const IMAGE_PASTE_WAIT_TIMEOUT_MS = 60_000;
