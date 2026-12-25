import { afterEach, describe, expect, it, vi } from 'vitest';
import { GraphicsScanner, MAX_ENCODED_BYTES, type Bytes } from '../../src/renderers/terminal/kittyGraphics';
import {
  decodeWithWebview,
  GraphicsCommands,
  IMAGE_LIMITS,
  ImageBudget,
  TerminalImages,
  type ImageLimits,
} from '../../src/renderers/terminal/terminalImages';
import { base64, HeldDecoder, png, settle, transmit, type FakePicture } from '../support/kittyImages';

const SMALL: ImageLimits = { side: 100, pixels: 5000, images: 3, placements: 2, terminalBytes: 40_000 };

function make(limits: ImageLimits = IMAGE_LIMITS, budget = new ImageBudget(1e9)) {
  const decoder = new HeldDecoder();
  const images = new TerminalImages<FakePicture>(decoder.decode, limits, budget);
  const onChange = vi.fn();
  images.subscribe(onChange);
  const commands = new GraphicsCommands(images);
  const send = (text: string) => {
    for (const { command } of new GraphicsScanner().scan(new TextEncoder().encode(text))) {
      if (command === null) commands.dropUpload();
      else commands.apply(command);
    }
  };
  /** Sends and decodes a PNG, `width` telling it from others. */
  const show = async (id: number, width = 10, control = 'c=4,r=2') => {
    send(transmit(`a=T,U=1,q=2,f=100,i=${id},${control}`, png(width, 10)));
    return decoder.finish();
  };
  const width = (id: number, placement = 0) => images.find(id, placement)?.picture.width;
  return { commands, decoder, images, onChange, send, show, width };
}

describe('TerminalImages (#441)', () => {
  it('places a PNG sent whole or in chunks once it is decoded', async () => {
    const { decoder, images, onChange, send } = make();
    for (const [size, width] of [[4096, 30], [4, 31]] as const) {
      onChange.mockClear();
      send(transmit('a=T,U=1,q=2,f=100,i=42,c=4,r=2', png(width, 20), size));
      const picture = await decoder.finish();
      expect(images.find(42, 0)).toEqual({ picture, placement: { cols: 4, rows: 2 } });
      expect(Array.from(picture.image.bytes)).toEqual(Array.from(png(width, 20)));
      expect(onChange).toHaveBeenCalled();
    }
    expect(images.find(41, 0)).toBeNull();
  });

  it('shows nothing until the data is decoded, or without a placement', async () => {
    const { decoder, images, send } = make();
    send(transmit('a=t,f=100,i=1', png(10, 10)));
    expect(images.drawable).toBe(false);
    const picture = await decoder.finish();
    expect(images.find(1, 0)).toBeNull();
    send('\x1b_Ga=p,U=1,i=1,c=3,r=1\x1b\\');
    expect(images.find(1, 0)).toEqual({ picture, placement: { cols: 3, rows: 1 } });
  });

  it('keeps the data of an image placed another way, and does not draw it', async () => {
    const { decoder, images, send } = make();
    send(transmit('a=T,f=100,i=1,c=3,r=1', png(10, 10)));
    await decoder.finish();
    send('\x1b_Ga=p,i=1,c=3,r=1\x1b\\');
    expect(images.find(1, 0)).toBeNull();
    send('\x1b_Ga=p,U=1,i=1\x1b\\');
    expect(images.find(1, 0)?.placement).toEqual({ cols: 0, rows: 0 });
  });

  it('has something to draw only while an image it can show has a placement', async () => {
    const { decoder, images, send } = make();
    send(transmit('a=t,f=100,i=1', png(10, 10)));
    await decoder.finish();
    expect(images.drawable).toBe(false);
    send('\x1b_Ga=p,U=1,i=1,c=3,r=1\x1b\\');
    expect(images.drawable).toBe(true);
    // The old image shows until the new one, which has no placement, is decoded.
    send(transmit('a=t,f=100,i=1', png(20, 10)));
    expect(images.drawable).toBe(true);
    await decoder.finish();
    expect(images.drawable).toBe(false);
    send('\x1b_Ga=p,U=1,i=1,c=3,r=1\x1b\\');
    expect(images.drawable).toBe(true);
    send('\x1b_Ga=d,d=i,i=1\x1b\\');
    expect(images.drawable).toBe(false);
    expect(images.empty).toBe(false);
  });

  it('takes raw data of exactly the stated size', async () => {
    const { decoder, images, send } = make();
    for (const [control, length, format] of [
      ['f=24,s=2,v=3', 18, 'rgb'],
      ['f=32,s=2,v=3', 24, 'rgba'],
      ['s=2,v=3', 24, 'rgba'],
    ] as const) {
      send(transmit(`a=T,U=1,i=1,${control}`, new Uint8Array(length)));
      expect((await decoder.finish()).image).toMatchObject({ format, width: 2, height: 3 });
      for (const wrong of [length - 1, length + 1, length * 40]) {
        send(transmit(`a=T,U=1,i=1,${control}`, new Uint8Array(wrong)));
        expect(images.find(1, 0)).toBeNull();
      }
    }
    send(transmit('a=T,U=1,i=1,f=32', new Uint8Array(24)));
    expect(decoder.started).toHaveLength(3);
  });

  it('picks a placement by its ID, or the newest', async () => {
    const { images, send, show } = make(SMALL);
    await show(1, 10, 'c=1,r=1,p=7');
    send('\x1b_Ga=p,U=1,i=1,p=8,c=2,r=1\x1b\\');
    const cols = (placement: number) => images.find(1, placement)?.placement.cols;
    expect([cols(7), cols(8), cols(0), cols(9)]).toEqual([1, 2, 2, undefined]);
    send('\x1b_Ga=p,U=1,i=1,p=7,c=3,r=1\x1b\\');
    expect([cols(7), cols(0)]).toEqual([3, 3]);
    send('\x1b_Ga=p,U=1,i=1,p=9,c=4,r=1\x1b\\');
    expect([cols(7), cols(8), cols(9)]).toEqual([3, undefined, 4]);
  });

  it('shows the old image until its replacement is decoded, and closes it then', async () => {
    const { decoder, send, show, width } = make();
    const old = await show(1, 10);
    send(transmit('a=T,U=1,f=100,i=1,c=4,r=2', png(20, 10)));
    expect(width(1)).toBe(10);
    await decoder.finish();
    expect(width(1)).toBe(20);
    expect(old.closed).toBe(true);
  });

  it.each([
    ['fails to decode', (h: ReturnType<typeof make>) => h.decoder.fail(), true],
    ['decodes to another size', (h: ReturnType<typeof make>) => h.decoder.finish({ width: 99, height: 10 }), true],
    ['is not an image', () => Promise.resolve(), false],
  ])('shows nothing when a replacement %s', async (_name, settleIt, valid) => {
    const h = make();
    const old = await h.show(1);
    h.send(transmit('a=T,U=1,f=100,i=1,c=4,r=2', valid ? png(20, 10) : new Uint8Array(99)));
    await settleIt(h);
    expect(h.images.find(1, 0)).toBeNull();
    expect(old.closed).toBe(true);
    expect(h.decoder.pictures.every(({ closed }) => closed)).toBe(true);
    await h.show(1, 30);
    expect(h.width(1)).toBe(30);
  });

  it('decodes one image at a time, and only the last of several replacements', async () => {
    const { decoder, send, show, width } = make();
    await show(1, 10);
    for (const size of [20, 30, 40]) send(transmit('a=T,U=1,f=100,i=1,c=4,r=2', png(size, 10)));
    expect(decoder.started).toHaveLength(2);
    const stale = await decoder.finish();
    expect(stale.closed).toBe(true);
    expect(width(1)).toBe(10);
    await decoder.finish();
    expect(width(1)).toBe(40);
    expect(decoder.started.map((image) => image.width)).toEqual([10, 20, 40]);
  });

  it('does not decode an image deleted while it waited', async () => {
    const { decoder, send } = make();
    for (const id of [1, 2]) send(transmit(`a=T,U=1,f=100,i=${id},c=1,r=1`, png(10, 10)));
    send('\x1b_Ga=d,d=I,i=2\x1b\\');
    await decoder.finish();
    expect(decoder.started).toHaveLength(1);
  });

  it('d=i takes the placements and keeps the data; d=I frees it with the last placement', async () => {
    const { images, send, show } = make();
    const picture = await show(1, 10, 'c=1,r=1,p=7');
    send('\x1b_Ga=d,d=i,i=1\x1b\\');
    expect(images.find(1, 0)).toBeNull();
    send('\x1b_Ga=p,U=1,i=1,p=7,c=1,r=1\x1b\\\x1b_Ga=p,U=1,i=1,p=8,c=2,r=1\x1b\\');
    expect(images.find(1, 0)).not.toBeNull();
    send('\x1b_Ga=d,d=I,i=1,p=8\x1b\\');
    expect(images.find(1, 0)?.placement.cols).toBe(1);
    expect(picture.closed).toBe(false);
    send('\x1b_Ga=d,d=I,i=1\x1b\\');
    expect(picture.closed).toBe(true);
    send('\x1b_Ga=p,U=1,i=1,c=1,r=1\x1b\\');
    expect(images.find(1, 0)).toBeNull();
  });

  it('d=r takes the placements of a range of IDs, and d=R the data too', async () => {
    const { decoder, images, send, show, width } = make();
    for (const id of [1, 2, 3, 4]) await show(id);
    send('\x1b_Ga=d,d=r,x=2,y=2\x1b\\\x1b_Ga=d,d=R,x=3,y=4\x1b\\');
    expect([1, 2, 3, 4].map((id) => width(id))).toEqual([10, undefined, undefined, undefined]);
    expect(decoder.pictures.map(({ closed }) => closed)).toEqual([false, false, true, true]);
    send('\x1b_Ga=p,U=1,i=2,c=1,r=1\x1b\\\x1b_Ga=p,U=1,i=3,c=1,r=1\x1b\\');
    expect([width(2), width(3)]).toEqual([10, undefined]);
    // An image that is still being decoded is in the range too.
    send(transmit('a=T,U=1,f=100,i=5,c=1,r=1', png(20, 10)) + '\x1b_Ga=d,d=R,x=1,y=4294967295,q=2\x1b\\');
    expect((await decoder.finish()).closed).toBe(true);
    expect(images.bytes).toBe(0);
  });

  it('keeps the part of the image a placement asks for', async () => {
    const { images, send, show } = make();
    await show(1);
    send('\x1b_Ga=p,U=1,i=1,p=7,c=3,r=4,x=1,y=2,w=5,h=6,z=-3,q=2\x1b\\');
    expect(images.find(1, 7)?.placement).toEqual({
      cols: 3,
      rows: 4,
      crop: { x: 1, y: 2, width: 5, height: 6 },
    });
    send(transmit('a=T,f=32,s=20,v=20,i=2,U=1,c=4,r=2,x=2,C=1,q=2', new Uint8Array(1600)));
    send('\x1b_Ga=p,U=1,i=1,p=8,x=-1\x1b\\');
    expect(images.find(1, 8)).toBeNull();
  });

  it('a delete takes the old image a pending replacement still shows', async () => {
    const { decoder, images, send, show } = make();
    await show(1);
    send(transmit('a=T,U=1,f=100,i=1,c=4,r=2', png(20, 10)) + '\x1b_Ga=d,d=i,i=1\x1b\\');
    expect(images.find(1, 0)).toBeNull();
    await decoder.finish();
    expect(images.find(1, 0)).toBeNull();
  });

  it.each(['a=d', 'a=d,d=a', 'a=d,d=a,i=1', 'a=d,d=A,i=1', 'a=d,d=A', 'a=d,d=c', 'a=d,d=P,x=1,y=1', 'a=d,d=Z,z=0', 'a=d,d=i,i=2', 'a=d,d=R', 'a=d,d=R,x=2,y=9', 'a=d,d=R,x=9,y=1', 'a=d,d=R,x=-1,y=9'])(
    'the delete %s leaves the image',
    async (control) => {
      const { send, show, width } = make();
      await show(1);
      send(`\x1b_G${control}\x1b\\`);
      expect(width(1)).toBe(10);
    },
  );

  it.each([
    ['a delete', '\x1b_Ga=d,d=a\x1b\\'],
    ['a command cut short', '\x1b_Gm=1;QUJD\x18'],
    ['a new transmission', transmit('a=T,U=1,f=100,i=2,c=1,r=1', png(20, 10))],
  ])('%s ends an unfinished upload, and the next one works', async (_name, between) => {
    const { decoder, images, send, show, width } = make();
    const [first, ...rest] = transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(10, 10), 16).split(/(?<=\x1b\\)/);
    send(`${first}${between}`);
    if (decoder.started.length > 0) await decoder.finish();
    send(rest.join(''));
    await settle();
    expect(images.find(1, 0)).toBeNull();
    expect(decoder.started.some((image) => image.width === 10)).toBe(false);
    await show(1, 30);
    expect(width(1)).toBe(30);
  });

  it('a query in the middle of an upload changes nothing', async () => {
    const { decoder, send, width } = make();
    const chunks = transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(10, 10), 16).split(/(?<=\x1b\\)/);
    send(chunks.join('\x1b_Ga=q,i=9,s=1,v=1,f=24;AAAA\x1b\\'));
    await decoder.finish();
    expect(width(1)).toBe(10);
  });

  it.each([
    ['a file', 'i=1,f=100,t=f'],
    ['a temporary file', 'i=1,f=100,t=t'],
    ['shared memory', 'i=1,f=32,s=1,v=1,t=s'],
    ['compressed data', 'i=1,f=100,o=z'],
    ['an unknown format', 'i=1,f=99'],
    ['no ID', 'f=100'],
    ['ID 0', 'i=0,f=100'],
    ['an ID past 32 bits', 'i=4294967296,f=100'],
    ['a negative ID', 'i=-1,f=100'],
  ])('ignores %s, in chunks too', async (_name, control) => {
    const { decoder, images, send } = make();
    send(transmit(`a=T,U=1,c=1,r=1,${control}`, png(10, 10)));
    send(transmit(`a=T,U=1,c=1,r=1,${control}`, png(10, 10), 16));
    await settle();
    expect(decoder.started).toEqual([]);
    expect(images.bytes).toBe(0);
  });

  it('an ignored replacement takes the old image away', async () => {
    const { images, send, show } = make();
    await show(1);
    send(`\x1b_Ga=T,U=1,i=1,f=100,t=f;${base64(new TextEncoder().encode('/tmp/x.png'))}\x1b\\`);
    expect(images.find(1, 0)).toBeNull();
  });

  describe('hostile images', () => {
    const jpeg = Uint8Array.from([0xff, 0xd8, 0xff, 0xe0, ...new Array<number>(60).fill(0)]);
    const noHeader = png(10, 10);
    noHeader[12] = 0x58;
    it.each([
      ['a side of 0', png(0, 10)],
      ['a side over the limit', png(IMAGE_LIMITS.side + 1, 1)],
      ['too many pixels', png(4097, 4096)],
      ['the largest header', png(0xffffffff, 0xffffffff)],
      ['no IHDR first', noHeader],
      ['only a signature', png(10, 10).slice(0, 20)],
      ['a JPEG', jpeg],
      ['an SVG', new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"/>')],
      ['nothing', new Uint8Array()],
    ])('never decodes %s', async (_name, bytes) => {
      const { decoder, images, send } = make();
      send(transmit('a=T,U=1,f=100,i=1,c=1,r=1', bytes));
      await settle();
      expect(decoder.started).toEqual([]);
      expect(images.bytes).toBe(0);
    });

    it('decodes the largest image allowed', () => {
      const { decoder, send } = make();
      send(transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(4096, 4096)));
      expect(decoder.started).toHaveLength(1);
    });

    it('refuses raw sizes before it reads the data, and data that is not base64', () => {
      const { decoder, send } = make();
      const decode = vi.spyOn(globalThis, 'atob');
      send(transmit('a=T,U=1,f=32,i=1,s=99999,v=99999', new Uint8Array(64)));
      send(transmit('a=T,U=1,f=32,i=1,s=1,v=1', new Uint8Array(64)));
      expect(decode).not.toHaveBeenCalled();
      decode.mockRestore();
      send('\x1b_Ga=T,U=1,f=100,i=1;!!!!\x1b\\');
      expect(decoder.started).toEqual([]);
    });

    it('holds no more than its data for an upload, however it is chunked', async () => {
      const { commands, decoder, send, width } = make();
      const [first = '', ...rest] = transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(10, 10), 16).split(/(?<=\x1b\\)/);
      const held = () => (commands as unknown as { upload: { data: Bytes } }).upload.data.held;
      send(first);
      const before = held();
      send('\x1b_Gm=1;\x1b\\'.repeat(1000) + '\x1b_Gm=1\x1b\\'.repeat(1000));
      expect(held()).toBe(before);
      send(rest.join(''));
      await decoder.finish();
      expect(width(1)).toBe(10);
      // A megabyte of output with 4 characters of data in every kilobyte.
      send('\x1b_Ga=t,f=100,i=2,m=1;\x1b\\');
      for (let i = 0; i < 1000; i += 1) send(`\x1b_Gm=1,X=${'1'.repeat(1000)};QUJD\x1b\\`);
      expect(held()).toBeGreaterThanOrEqual(4000);
      expect(held()).toBeLessThanOrEqual(8000);
    });

    it('drops an upload whose chunks pass the bound together', () => {
      const { commands, decoder } = make();
      const chunk = 'A'.repeat(1024 * 1024);
      const keys = (text: string) => new Map(text.split(',').map((pair) => [pair.charAt(0), pair.slice(2)]));
      // Raw data of the right size, so only the bound can refuse it: 2048 pixels a row, 8 KiB of base64.
      const upload = (rows: number) => {
        commands.apply({ keys: keys(`a=T,U=1,f=24,i=1,s=2048,v=${rows},m=1`), payload: '' });
        for (let sent = 0; sent < MAX_ENCODED_BYTES; sent += chunk.length) commands.apply({ keys: keys('m=1'), payload: chunk });
        commands.apply({ keys: keys('m=0'), payload: 'A'.repeat((rows - 1536) * 8192) });
      };
      upload(1537);
      expect(decoder.started).toEqual([]);
      upload(1536);
      expect(decoder.started).toHaveLength(1);
    });
  });

  it('keeps at most the limit of images, dropping the least recently drawn', async () => {
    const { decoder, images, show, width } = make(SMALL);
    for (const id of [1, 2, 3]) await show(id);
    images.find(1, 0);
    await show(4);
    expect([1, 2, 3, 4].map((id) => width(id))).toEqual([10, undefined, 10, 10]);
    expect(decoder.pictures[1]?.closed).toBe(true);
  });

  it('keeps at most the limit of pixels in a terminal, one image waiting to be decoded included', async () => {
    const { images, send, show, width } = make({ ...SMALL, images: 99 });
    send(transmit('a=T,U=1,f=100,i=9,c=1,r=1', png(90, 50)));
    expect(images.bytes).toBe(18_000);
    await settle();
    send(transmit('a=T,U=1,f=100,i=8,c=1,r=1', png(100, 50)));
    expect(images.bytes).toBe(38_000);
    send(transmit('a=T,U=1,f=100,i=7,c=1,r=1', png(100, 50)));
    expect(images.bytes).toBe(40_000);
    expect(width(9)).toBeUndefined();
    await expect(show(6)).resolves.toMatchObject({ closed: true });
  });

  it("gives up the old image when it and its replacement don't fit together", async () => {
    const { decoder, images, send } = make({ ...SMALL, terminalBytes: 20_000 });
    send(transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(100, 50)));
    const old = await decoder.finish();
    send(transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(100, 49)));
    expect(old.closed).toBe(true);
    expect(images.bytes).toBe(19_600);
  });

  it('keeps at most the limit of pixels over all terminals', async () => {
    const budget = new ImageBudget(1000);
    const a = make(IMAGE_LIMITS, budget);
    const b = make(IMAGE_LIMITS, budget);
    await a.show(1, 10);
    await b.show(1, 10);
    expect(a.width(1)).toBe(10);
    await b.show(2, 11);
    expect([a.width(1), b.width(1), b.width(2)]).toEqual([10, undefined, 11]);
    a.images.dispose();
    await b.show(3, 12);
    expect([b.width(2), b.width(3)]).toEqual([11, 12]);
  });

  it('clears everything', async () => {
    const { decoder, images, onChange, send, show, width } = make();
    const shown = await show(1);
    send(transmit('a=T,U=1,f=100,i=2,c=1,r=1', png(10, 10)));
    onChange.mockClear();
    images.clear();
    expect(shown.closed).toBe(true);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect((await decoder.finish()).closed).toBe(true);
    expect([width(1), width(2)]).toEqual([undefined, undefined]);
    await show(1, 30);
    expect(width(1)).toBe(30);
  });

  it('disposed while decoding: closes the image, says nothing, and reads no more', async () => {
    const { decoder, images, onChange, send, show } = make();
    const shown = await show(1);
    send(transmit('a=T,U=1,f=100,i=2,c=1,r=1', png(10, 10)) + transmit('a=T,U=1,f=100,i=3,c=1,r=1', png(10, 10)));
    onChange.mockClear();
    images.dispose();
    expect(shown.closed).toBe(true);
    expect((await decoder.finish()).closed).toBe(true);
    send(transmit('a=T,U=1,f=100,i=4,c=1,r=1', png(10, 10)));
    await settle();
    expect(onChange).not.toHaveBeenCalled();
    expect(decoder.started).toHaveLength(2);
    expect(images.bytes).toBe(0);
  });
});

describe('one terminal in two instances (#441)', () => {
  const chunks = transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(10, 10), 16).split(/(?<=\x1b\\)/);
  const run = (commands: GraphicsCommands<FakePicture>, text: string) => {
    for (const { command } of new GraphicsScanner().scan(new TextEncoder().encode(text))) {
      if (command !== null) commands.apply(command);
    }
  };

  it("keeps each output's upload to itself, and shows its images in both", async () => {
    const { commands, decoder, images, width } = make();
    const other = new GraphicsCommands(images);
    // The same chunks, interleaved as two streams of one terminal would bring them.
    for (const chunk of chunks) {
      run(commands, chunk);
      run(other, chunk);
    }
    await decoder.finish();
    expect(decoder.started.map((image) => image.bytes.length)).toEqual([png(10, 10).length]);
    expect(width(1)).toBe(10);
    expect(decoder.pictures.map(({ closed }) => closed)).toEqual([false]);
  });

  it('counts an image both bring once, so it takes the place of no other', async () => {
    // As with the real limits: a small image, then one of more than half the terminal's bytes.
    const { commands, decoder, images, width } = make({ ...IMAGE_LIMITS, terminalBytes: 40_000 });
    const other = new GraphicsCommands(images);
    const small = transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(10, 10));
    const large = transmit('a=T,U=1,f=100,i=2,c=1,r=1', png(90, 100));
    for (const image of [small, large]) {
      run(commands, image);
      await decoder.finish();
    }
    expect([width(1), width(2)]).toEqual([10, 90]);
    run(other, small + large);
    expect([width(1), width(2)]).toEqual([10, 90]);
    expect(images.bytes).toBe(400 + 36_000);
    expect(decoder.started).toHaveLength(2);
  });

  it('the same image sent again takes the new placement, and drops the old ones', async () => {
    const { commands, decoder, images } = make();
    run(commands, transmit('a=T,U=1,f=100,i=1,p=7,c=1,r=1', png(10, 10)));
    await decoder.finish();
    run(commands, transmit('a=T,U=1,f=100,i=1,p=8,c=2,r=1', png(10, 10)));
    expect(images.find(1, 7)).toBeNull();
    expect(images.find(1, 8)?.placement.cols).toBe(2);
    // The same size and length, another picture.
    const changed = png(10, 10);
    changed[changed.length - 1] = 1;
    run(commands, transmit('a=T,U=1,f=100,i=1,c=1,r=1', changed));
    expect(decoder.started).toHaveLength(2);
  });

  it('an image that is replaced goes before any other', async () => {
    const shared = new ImageBudget(40_000);
    for (const [limits, budget] of [
      [{ ...IMAGE_LIMITS, terminalBytes: 40_000 }, new ImageBudget(1e9)],
      [IMAGE_LIMITS, shared],
    ] as const) {
      const { decoder, send, show, width } = make(limits, budget);
      await show(1);
      send(transmit('a=T,U=1,f=100,i=2,c=1,r=1', png(90, 100)));
      await decoder.finish();
      send(transmit('a=T,U=1,f=100,i=2,c=1,r=1', png(91, 100)));
      await decoder.finish();
      expect([width(1), width(2)]).toEqual([10, 91]);
    }
  });

  it('a view that throws stops neither the decoding nor the other views', async () => {
    const { decoder, images, send, width } = make();
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    const later = vi.fn();
    images.subscribe(() => {
      throw new Error('cannot draw');
    });
    images.subscribe(later);
    for (const id of [1, 2]) {
      send(transmit(`a=T,U=1,f=100,i=${id},c=1,r=1`, png(10, 10)));
      later.mockClear();
      await decoder.finish();
      expect(later).toHaveBeenCalled();
    }
    expect([width(1), width(2)]).toEqual([10, 10]);
    expect(error).toHaveBeenCalled();
    error.mockRestore();
  });

  it('ignores what an ended instance had yet to run, and tells only those who listen', async () => {
    const { commands, decoder, images, show, width } = make();
    const stay = vi.fn();
    const leave = vi.fn();
    images.subscribe(stay);
    const stop = images.subscribe(leave);
    stop();
    await show(1);
    commands.end();
    run(commands, transmit('a=T,U=1,f=100,i=2,c=1,r=1', png(10, 10)));
    run(commands, '\x1b_Ga=d,d=I,i=1\x1b\\');
    commands.reset();
    expect(width(1)).toBe(10);
    expect(decoder.started).toHaveLength(1);
    expect(stay).toHaveBeenCalled();
    expect(leave).not.toHaveBeenCalled();
  });
});

describe('decodeWithWebview', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('gives the decoder PNG bytes as a blob, and raw data as pixels', async () => {
    const decode = vi.fn((_source: Blob | { data: Uint8ClampedArray }) => Promise.resolve({}));
    vi.stubGlobal('createImageBitmap', decode);
    vi.stubGlobal('ImageData', class { constructor(readonly data: Uint8ClampedArray, readonly width: number, readonly height: number) {} });
    const bytes = Uint8Array.from([1, 2, 3, 4, 5, 6]);
    await decodeWithWebview({ format: 'png', width: 1, height: 1, bytes });
    await decodeWithWebview({ format: 'rgb', width: 2, height: 1, bytes });
    await decodeWithWebview({ format: 'rgba', width: 1, height: 1, bytes: bytes.slice(0, 4) });
    const [blob, rgb, rgba] = decode.mock.calls.map(([source]) => source);
    expect(blob).toMatchObject({ size: 6, type: 'image/png' });
    expect(Array.from((rgb as { data: Uint8ClampedArray }).data)).toEqual([1, 2, 3, 255, 4, 5, 6, 255]);
    expect(rgba).toMatchObject({ width: 1, height: 1, data: Uint8ClampedArray.of(1, 2, 3, 4) });
  });
});
