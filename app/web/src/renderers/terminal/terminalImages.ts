import { Bytes, MAX_ENCODED_BYTES, type GraphicsCommand } from './kittyGraphics';

/** The part of an `ImageBitmap` that is used. */
export interface Picture {
  readonly width: number;
  readonly height: number;
  close(): void;
}

/** Bytes the store has checked: `width` × `height` are within the limits. */
export interface EncodedImage {
  readonly format: 'png' | 'rgb' | 'rgba';
  readonly width: number;
  readonly height: number;
  readonly bytes: Uint8Array<ArrayBuffer>;
}

export type DecodeImage<P extends Picture> = (image: EncodedImage) => Promise<P>;

export interface ImageLimits {
  /** Pixels on one side of an image. */
  readonly side: number;
  readonly pixels: number;
  readonly images: number;
  /** Placements of one image. */
  readonly placements: number;
  /** Bytes of decoded pixels in one terminal. */
  readonly terminalBytes: number;
}

export const IMAGE_LIMITS: ImageLimits = {
  side: 8192,
  pixels: 16_777_216,
  images: 64,
  placements: 16,
  terminalBytes: 64 * 1024 * 1024,
};
/** Bytes of decoded pixels in all the app's terminals together. */
export const APP_IMAGE_BYTES = 256 * 1024 * 1024;

/** The part of an image a placement shows, in its pixels. A size of 0 is the rest of the image. */
export interface Crop {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

/** The grid an image is fitted into. 0 is a side the program left out. */
export interface Placement {
  readonly cols: number;
  readonly rows: number;
  /** Absent for the whole image. */
  readonly crop?: Crop;
}

export interface PlacedImage<P extends Picture> {
  readonly picture: P;
  readonly placement: Placement;
}

interface Entry<P extends Picture> {
  readonly id: number;
  /** The same for the same image sent again. */
  readonly fingerprint: string;
  readonly cost: number;
  readonly width: number;
  readonly height: number;
  /** Null until decoded. */
  picture: P | null;
  /** The image this one replaces, shown until this one is decoded. */
  previous: Entry<P> | null;
  /** By placement ID, the newest last. */
  readonly placements: Map<number, Placement>;
  used: number;
}

interface Upload {
  readonly keys: ReadonlyMap<string, string>;
  /** The base64 so far. Null when the image is ignored; its chunks are then read and dropped. */
  data: Bytes | null;
}

const MAX_ID = 0xffff_ffff;
const utf8 = new TextEncoder();
const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
/** The IHDR chunk's length (13) and name, which come first in every PNG. */
const PNG_HEADER = [...PNG_SIGNATURE, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52];

/** The app's images by last use, so the total is bounded over every terminal. */
export class ImageBudget {
  private clock = 0;
  private readonly stores = new Set<TerminalImages<Picture>>();

  constructor(private readonly bytes: number) {}

  tick(): number {
    this.clock += 1;
    return this.clock;
  }

  add(store: TerminalImages<Picture>): void {
    this.stores.add(store);
  }

  remove(store: TerminalImages<Picture>): void {
    this.stores.delete(store);
  }

  /** Whether all the terminals' images together are past the limit. */
  get exceeded(): boolean {
    return [...this.stores].reduce((sum, store) => sum + store.bytes, 0) > this.bytes;
  }

  /** Drops the least recently used images, never the one just added, until the total fits. */
  enforce(keep: object): void {
    while (this.exceeded) {
      let oldest: { store: TerminalImages<Picture>; used: number } | null = null;
      for (const store of this.stores) {
        const used = store.oldestUse(keep);
        if (used !== null && (oldest === null || used < oldest.used)) oldest = { store, used };
      }
      if (oldest === null) return;
      oldest.store.dropOldest(keep);
    }
  }
}

const appBudget = new ImageBudget(APP_IMAGE_BYTES);

/** Decodes with the webview's own decoder. It takes bytes, not a URL, so the CSP doesn't change. */
export const decodeWithWebview: DecodeImage<ImageBitmap> = ({ format, width, height, bytes }) => {
  if (format === 'png') return createImageBitmap(new Blob([bytes], { type: 'image/png' }));
  let rgba = new Uint8ClampedArray(bytes.buffer, bytes.byteOffset, bytes.length);
  if (format === 'rgb') {
    rgba = new Uint8ClampedArray(width * height * 4);
    for (let from = 0, to = 0; from < bytes.length; from += 3, to += 4) {
      rgba[to] = bytes[from] ?? 0;
      rgba[to + 1] = bytes[from + 1] ?? 0;
      rgba[to + 2] = bytes[from + 2] ?? 0;
      rgba[to + 3] = 255;
    }
  }
  return createImageBitmap(new ImageData(rgba, width, height));
};

/** A key's whole number, `missing` without the key, or null when it isn't one from 0 to 2^32 - 1. */
function numberOf(keys: ReadonlyMap<string, string>, key: string, missing = 0): number | null {
  const text = keys.get(key);
  if (text === undefined) return missing;
  if (!/^\d{1,10}$/.test(text)) return null;
  const value = Number(text);
  return value <= MAX_ID ? value : null;
}

function fromBase64(text: string): Uint8Array<ArrayBuffer> | null {
  let binary: string;
  try {
    binary = atob(text);
  } catch {
    return null;
  }
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

/** Tells images apart: FNV-1a in two halves, over the size and every byte. Not a secure hash. */
function fingerprintOf({ format, width, height, bytes }: EncodedImage): string {
  let a = 0x811c9dc5;
  let b = 0x050c5d1f;
  for (const byte of bytes) {
    a = Math.imul(a ^ byte, 0x01000193);
    b = Math.imul(b ^ byte, 0x5bd1e995) ^ (b >>> 15);
  }
  return [format, width, height, bytes.length, a, b].join('/');
}

/**
 * One terminal's images and their placements (#441), which may outlive an xterm instance and be
 * drawn by several. An image's size is checked before anything decodes it.
 */
export class TerminalImages<P extends Picture = ImageBitmap> {
  private readonly listeners = new Set<() => void>();
  private readonly entries = new Map<number, Entry<P>>();
  private queue: { entry: Entry<P>; image: EncodedImage }[] = [];
  private decoding = false;
  private disposed = false;

  constructor(
    private readonly decode: DecodeImage<P>,
    private readonly limits: ImageLimits = IMAGE_LIMITS,
    private readonly budget: ImageBudget = appBudget,
  ) {
    budget.add(this as unknown as TerminalImages<Picture>);
  }

  /** `listener` is called when what `find` answers may have changed. */
  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  get empty(): boolean {
    return this.entries.size === 0;
  }

  /** Whether `find` can answer with an image now: one that is decoded and has a placement. */
  get drawable(): boolean {
    for (const entry of this.entries.values()) {
      const shown = this.shown(entry);
      if (shown !== null && shown.placements.size > 0) return true;
    }
    return false;
  }

  /** The decoded image an ID stands for: the old one until its replacement is decoded. */
  private shown(entry: Entry<P>): (Entry<P> & { picture: P }) | null {
    const shown = entry.picture === null ? entry.previous : entry;
    return shown === null || shown.picture === null ? null : (shown as Entry<P> & { picture: P });
  }

  /** What the images hold or will hold once decoded. */
  get bytes(): number {
    let sum = 0;
    for (const entry of this.entries.values()) sum += entry.cost + (entry.previous?.cost ?? 0);
    return sum;
  }

  /** The image to draw for a cell's IDs. A placement ID of 0 takes the newest placement. */
  find(id: number, placementId: number): PlacedImage<P> | null {
    const newest = this.entries.get(id);
    const entry = newest === undefined ? null : this.shown(newest);
    if (newest === undefined || entry === null) return null;
    const placement =
      placementId === 0 ? [...entry.placements.values()].at(-1) : entry.placements.get(placementId);
    if (placement === undefined) return null;
    newest.used = this.budget.tick();
    return { picture: entry.picture, placement };
  }

  clear(): void {
    this.queue = [];
    if (this.entries.size === 0) return;
    for (const entry of [...this.entries.values()]) this.drop(entry);
    this.changed();
  }

  dispose(): void {
    this.listeners.clear();
    this.clear();
    this.disposed = true;
    this.budget.remove(this as unknown as TerminalImages<Picture>);
  }

  /** The last use of the least recently used image but `keep`. */
  oldestUse(keep: object): number | null {
    return this.oldest(keep)?.used ?? null;
  }

  dropOldest(keep: object): void {
    const entry = this.oldest(keep);
    if (entry === null) return;
    this.drop(entry);
    this.changed();
  }

  private changed(): void {
    for (const listener of [...this.listeners]) {
      try {
        listener();
      } catch (error) {
        // A view that can't draw doesn't stop the decoding, nor the other views.
        console.error(error);
      }
    }
  }

  private oldest(keep: object): Entry<P> | null {
    let oldest: Entry<P> | null = null;
    for (const entry of this.entries.values()) {
      if (entry !== keep && (oldest === null || entry.used < oldest.used)) oldest = entry;
    }
    return oldest;
  }

  /**
   * Takes one image's keys and all of its base64, null for an image that can't be drawn: that one
   * still ends the image it would have replaced.
   */
  store(keys: ReadonlyMap<string, string>, encoded: string | null): void {
    if (this.disposed) return;
    const id = numberOf(keys, 'i') ?? 0;
    const placement = keys.get('a') === 'T' ? this.placementOf(keys) : null;
    const old = this.entries.get(id);
    const image = encoded === null ? null : this.check(keys, encoded);
    if (image === null) {
      // The program's new image can't be drawn, and its old one is no longer meant.
      if (old !== undefined) {
        this.drop(old);
        this.changed();
      }
      return;
    }
    const fingerprint = fingerprintOf(image);
    if (old?.fingerprint === fingerprint) {
      // Every panel on the terminal brings each image once: the second copy is the one there is.
      old.placements.clear();
      if (placement !== null) old.placements.set(placement.id, placement.grid);
      old.used = this.budget.tick();
      this.changed();
      return;
    }
    const entry: Entry<P> = {
      id,
      fingerprint,
      cost: Math.max(image.width * image.height * 4, image.bytes.length),
      width: image.width,
      height: image.height,
      picture: null,
      previous: old === undefined ? null : old.picture === null ? old.previous : old,
      placements: new Map(placement === null ? [] : [[placement.id, placement.grid]]),
      used: this.budget.tick(),
    };
    if (entry.previous !== null) entry.previous.previous = null;
    this.entries.set(id, entry);
    while (this.entries.size > this.limits.images) this.dropOldest(entry);
    // The image being replaced goes before any other.
    if (this.bytes > this.limits.terminalBytes || this.budget.exceeded) this.dropPrevious(entry);
    while (this.bytes > this.limits.terminalBytes && this.oldest(entry) !== null) this.dropOldest(entry);
    this.budget.enforce(entry);
    // An image that was replaced or dropped while it waited isn't decoded, nor its bytes kept.
    this.queue = this.queue.filter((waiting) => this.entries.get(waiting.entry.id) === waiting.entry);
    this.queue.push({ entry, image });
    void this.decodeNext();
  }

  /** The image's bytes, once its size is known to be within the limits; null for any other. */
  private check(keys: ReadonlyMap<string, string>, encoded: string): EncodedImage | null {
    const format = keys.get('f') ?? '32';
    if (format !== '100') {
      const width = numberOf(keys, 's') ?? 0;
      const height = numberOf(keys, 'v') ?? 0;
      const bytesPerPixel = format === '24' ? 3 : 4;
      if (!this.fits(width, height)) return null;
      // Checked before the base64 is decoded: 4 characters for every 3 bytes.
      if (Math.ceil((width * height * bytesPerPixel) / 3) * 4 < encoded.length) return null;
      const bytes = fromBase64(encoded);
      if (bytes === null || bytes.length !== width * height * bytesPerPixel) return null;
      return { format: format === '24' ? 'rgb' : 'rgba', width, height, bytes };
    }
    const bytes = fromBase64(encoded);
    if (bytes === null || bytes.length < PNG_HEADER.length + 8) return null;
    if (PNG_HEADER.some((byte, at) => bytes[at] !== byte)) return null;
    const view = new DataView(bytes.buffer);
    const width = view.getUint32(PNG_HEADER.length);
    const height = view.getUint32(PNG_HEADER.length + 4);
    return this.fits(width, height) ? { format: 'png', width, height, bytes } : null;
  }

  private fits(width: number, height: number): boolean {
    const { side, pixels } = this.limits;
    return width >= 1 && height >= 1 && width <= side && height <= side && width * height <= pixels;
  }

  /** One at a time. */
  private async decodeNext(): Promise<void> {
    if (this.decoding) return;
    this.decoding = true;
    for (let next = this.queue.shift(); next !== undefined; next = this.queue.shift()) {
      const { entry, image } = next;
      if (this.entries.get(entry.id) !== entry) continue;
      let picture: P | null = null;
      try {
        picture = await this.decode(image);
      } catch {
        // Not an image after all.
      }
      if (this.entries.get(entry.id) !== entry) {
        picture?.close();
        continue;
      }
      if (picture !== null && (picture.width !== entry.width || picture.height !== entry.height)) {
        picture.close();
        picture = null;
      }
      if (picture === null) {
        this.drop(entry);
      } else {
        entry.picture = picture;
        this.dropPrevious(entry);
      }
      this.changed();
    }
    this.decoding = false;
  }

  /** The virtual placement a command makes, or null: any other kind isn't drawn. */
  private placementOf(keys: ReadonlyMap<string, string>): { id: number; grid: Placement } | null {
    const id = numberOf(keys, 'p');
    const cols = numberOf(keys, 'c');
    const rows = numberOf(keys, 'r');
    if (keys.get('U') !== '1' || id === null || cols === null || rows === null) return null;
    if (!['x', 'y', 'w', 'h'].some((key) => keys.has(key))) return { id, grid: { cols, rows } };
    const x = numberOf(keys, 'x');
    const y = numberOf(keys, 'y');
    const width = numberOf(keys, 'w');
    const height = numberOf(keys, 'h');
    if (x === null || y === null || width === null || height === null) return null;
    return { id, grid: { cols, rows, crop: { x, y, width, height } } };
  }

  place(keys: ReadonlyMap<string, string>): void {
    const entry = this.entries.get(numberOf(keys, 'i') ?? 0);
    const placement = this.placementOf(keys);
    if (entry === undefined || placement === null) return;
    entry.placements.delete(placement.id);
    entry.placements.set(placement.id, placement.grid);
    for (const id of entry.placements.keys()) {
      if (entry.placements.size <= this.limits.placements) break;
      entry.placements.delete(id);
    }
    this.changed();
  }

  /**
   * Only the deletes by image ID, `d=i` and the range `d=r`, touch virtual placements. The protocol
   * keeps the deletes by position, `d=a` among them, away from them: the image goes when its cells
   * do. A capital letter frees the data too.
   */
  remove(keys: ReadonlyMap<string, string>): void {
    const what = keys.get('d');
    if (what === 'r' || what === 'R') {
      const first = numberOf(keys, 'x');
      const last = numberOf(keys, 'y');
      if (first === null || last === null) return;
      const range = [...this.entries.values()].filter(({ id }) => id >= first && id <= last);
      for (const entry of range) {
        entry.placements.clear();
        entry.previous?.placements.clear();
        if (what === 'R') this.drop(entry);
      }
      if (range.length > 0) this.changed();
      return;
    }
    const entry = this.entries.get(numberOf(keys, 'i') ?? 0);
    const placementId = numberOf(keys, 'p');
    if ((what !== 'i' && what !== 'I') || entry === undefined || placementId === null) return;
    for (const { placements } of entry.previous === null ? [entry] : [entry, entry.previous]) {
      if (placementId === 0) placements.clear();
      else placements.delete(placementId);
    }
    if (what === 'I' && entry.placements.size === 0) this.drop(entry);
    this.changed();
  }

  private dropPrevious(entry: Entry<P>): void {
    entry.previous?.picture?.close();
    entry.previous = null;
  }

  private drop(entry: Entry<P>): void {
    this.entries.delete(entry.id);
    this.dropPrevious(entry);
    entry.picture?.close();
    entry.picture = null;
  }
}

/** Direct, uncompressed data in a known format, for an image with an ID. */
function accepts(keys: ReadonlyMap<string, string>): boolean {
  return (
    (numberOf(keys, 'i') ?? 0) > 0 &&
    (keys.get('t') ?? 'd') === 'd' &&
    !keys.has('o') &&
    ['24', '32', '100'].includes(keys.get('f') ?? '32')
  );
}

/**
 * Runs one output's graphics commands on its terminal's images (#441). The output is untrusted:
 * only data sent in it is read, never a file or shared memory a command names, and nothing is
 * answered. What isn't supported is ignored, and its cells stay blank. An unfinished upload belongs
 * to the output, not to the terminal: another instance's output starts with a paint.
 */
export class GraphicsCommands<P extends Picture = ImageBitmap> {
  private upload: Upload | null = null;
  private ended = false;

  constructor(private readonly images: TerminalImages<P>) {}

  apply(command: GraphicsCommand): void {
    if (this.ended) return;
    const { keys } = command;
    const action = keys.get('a');
    if (action === undefined && this.upload !== null) {
      this.addChunk(this.upload, command);
      return;
    }
    switch (action ?? 't') {
      case 't':
      case 'T': {
        const upload = { keys, data: accepts(keys) ? new Bytes() : null };
        this.upload = upload;
        this.addChunk(upload, command);
        return;
      }
      case 'p':
        this.images.place(keys);
        return;
      case 'd':
        // As the protocol says, any delete ends an unfinished upload.
        this.upload = null;
        this.images.remove(keys);
        return;
      default:
        // Queries aren't answered, and animation isn't drawn.
        return;
    }
  }

  /** The output broke off: a paint replaced it, or a control character cut a command short. */
  dropUpload(): void {
    this.upload = null;
  }

  /** The program reset the terminal (RIS). */
  reset(): void {
    if (this.ended) return;
    this.upload = null;
    this.images.clear();
  }

  /** The instance is gone; output it had yet to parse changes nothing. */
  end(): void {
    this.ended = true;
    this.upload = null;
  }

  private addChunk(upload: Upload, { keys, payload }: GraphicsCommand): void {
    if (payload === null || (upload.data?.length ?? 0) + payload.length > MAX_ENCODED_BYTES) {
      upload.data = null;
    } else {
      upload.data?.add(utf8.encode(payload));
    }
    if (keys.get('m') === '1') return;
    this.upload = null;
    this.images.store(upload.keys, upload.data?.text() ?? null);
  }
}
