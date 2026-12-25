/** Builds kitty graphics commands and PNGs for tests, and a decoder whose answers the test gives. */
import { deflateSync } from 'node:zlib';
import type { EncodedImage, Picture } from '../../src/renderers/terminal/terminalImages';

export const PLACEHOLDER = '\u{10eeee}';
/** The first of the protocol's marks: numbers 0 to 4. */
export const MARK = ['\u0305', '\u030d', '\u030e', '\u0310', '\u0312'] as const;

export function base64(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString('base64');
}

function u32(value: number): Buffer {
  const out = Buffer.alloc(4);
  out.writeUInt32BE(value);
  return out;
}

/** The start of a PNG that says it is `width` × `height`; its pixel data is `data`. */
export function png(width: number, height: number, data: Uint8Array = deflateSync(Buffer.alloc(8))): Uint8Array {
  const chunk = (name: string, body: Uint8Array) =>
    Buffer.concat([u32(body.length), Buffer.from(name, 'latin1'), body, u32(0)]);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', Buffer.concat([u32(width), u32(height), Buffer.from([8, 2, 0, 0, 0])])),
    chunk('IDAT', data),
    chunk('IEND', new Uint8Array()),
  ]);
}

/** `ESC _ G control ; data ESC \`, in chunks of `size` characters of base64. */
export function transmit(control: string, bytes: Uint8Array, size = 4096): string {
  const data = base64(bytes);
  let out = '';
  for (let at = 0; at === 0 || at < data.length; at += size) {
    const more = at + size < data.length ? 1 : 0;
    out += `\x1b_G${at === 0 ? `${control},` : ''}m=${more};${data.slice(at, at + size)}\x1b\\`;
  }
  return out;
}

export interface FakePicture extends Picture {
  readonly image: EncodedImage;
  closed: boolean;
}

/** Holds every decode until the test settles it. */
export class HeldDecoder {
  readonly started: EncodedImage[] = [];
  readonly pictures: FakePicture[] = [];
  private readonly waiting: { resolve: (picture: FakePicture) => void; reject: (error: Error) => void }[] = [];

  readonly decode = (image: EncodedImage): Promise<FakePicture> => {
    this.started.push(image);
    return new Promise((resolve, reject) => this.waiting.push({ resolve, reject }));
  };

  /** Finishes the oldest unfinished decode, with the image's own size unless another is given. */
  async finish(size?: { width: number; height: number }): Promise<FakePicture> {
    const image = this.started[this.started.length - this.waiting.length];
    const next = this.waiting.shift();
    if (image === undefined || next === undefined) throw new Error('nothing is being decoded');
    const picture: FakePicture = {
      image,
      width: size?.width ?? image.width,
      height: size?.height ?? image.height,
      closed: false,
      close() {
        this.closed = true;
      },
    };
    this.pictures.push(picture);
    next.resolve(picture);
    await settle();
    return picture;
  }

  async fail(): Promise<void> {
    this.waiting.shift()?.reject(new Error('not an image'));
    await settle();
  }
}

export function settle(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}
