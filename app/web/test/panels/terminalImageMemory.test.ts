import { beforeEach, describe, expect, it } from 'vitest';
import type { HostId, TermId } from '../../src/model/ids';
import { TerminalImageMemory } from '../../src/panels/terminalImageMemory';
import { GraphicsScanner } from '../../src/renderers/terminal/kittyGraphics';
import {
  GraphicsCommands,
  IMAGE_LIMITS,
  ImageBudget,
  TerminalImages,
} from '../../src/renderers/terminal/terminalImages';
import { HeldDecoder, png, transmit } from '../support/kittyImages';

const HOST = 'host-1' as HostId;
const TERM = 'term-1' as TermId;

let decoder: HeldDecoder;
let memory: TerminalImageMemory;

/** `budget` is the bytes of pixels all the terminals may hold. */
function remember(budget = 1e9): void {
  const shared = new ImageBudget(budget);
  decoder = new HeldDecoder();
  memory = new TerminalImageMemory(
    () => new TerminalImages(decoder.decode, IMAGE_LIMITS, shared) as unknown as TerminalImages,
  );
}

const send = (images: TerminalImages, text: string) => {
  const commands = new GraphicsCommands(images);
  for (const { command } of new GraphicsScanner().scan(new TextEncoder().encode(text))) {
    if (command !== null) commands.apply(command);
  }
};
/** Sends image `id`, `width` × 10 pixels, and decodes it. */
const show = async (images: TerminalImages, id: number, width = 10) => {
  send(images, transmit(`a=T,U=1,q=2,f=100,i=${id},c=1,r=1`, png(width, 10)));
  return decoder.finish();
};
const widthOf = (images: TerminalImages, id = 1) => images.find(id, 0)?.picture.width;

describe('TerminalImageMemory (#441)', () => {
  beforeEach(() => remember());

  it('keeps a terminal its images while nothing shows it', async () => {
    const shown = memory.open(HOST, 'core-a', TERM);
    const picture = await show(shown.images, 1);
    shown.close(false);
    expect(picture.closed).toBe(false);
    const again = memory.open(HOST, 'core-a', TERM);
    expect(widthOf(again.images)).toBe(10);
    // One sent meanwhile never reached the app: a new ID is blank, and a reused one is the old image.
    expect(widthOf(again.images, 2)).toBeUndefined();
    await show(again.images, 1, 20);
    expect(widthOf(again.images)).toBe(20);
  });

  it('finishes decoding an image after the terminal is hidden', async () => {
    const shown = memory.open(HOST, 'core-a', TERM);
    send(shown.images, transmit('a=T,U=1,f=100,i=1,c=1,r=1', png(10, 10)));
    shown.close(false);
    await decoder.finish();
    expect(widthOf(memory.open(HOST, 'core-a', TERM).images)).toBe(10);
  });

  it('shares nothing between hosts, backend instances or terminals', async () => {
    await show(memory.open(HOST, 'core-a', TERM).images, 1);
    for (const [host, instance, term] of [
      ['host-2', 'core-a', TERM],
      [HOST, 'core-b', TERM],
      [HOST, 'core-a', 'term-2'],
    ] as const) {
      expect(widthOf(memory.open(host as HostId, instance, term as TermId).images)).toBeUndefined();
    }
  });

  it('gives two views the same images, and the last to close keeps them', async () => {
    const one = memory.open(HOST, 'core-a', TERM);
    const two = memory.open(HOST, 'core-a', TERM);
    expect(two.images).toBe(one.images);
    await show(one.images, 1);
    one.close(true);
    // Closing twice counts once.
    one.close(true);
    expect(widthOf(two.images)).toBe(10);
  });

  it('drops the images of an ended terminal once no view shows it', async () => {
    const one = memory.open(HOST, 'core-a', TERM);
    const two = memory.open(HOST, 'core-a', TERM);
    const picture = await show(one.images, 1);
    one.close(false);
    expect(picture.closed).toBe(false);
    two.close(true);
    expect(picture.closed).toBe(true);
    expect(widthOf(memory.open(HOST, 'core-a', TERM).images)).toBeUndefined();
  });

  it('keeps them when the last view to close did not see it end', async () => {
    const one = memory.open(HOST, 'core-a', TERM);
    const two = memory.open(HOST, 'core-a', TERM);
    await show(one.images, 1);
    one.close(true);
    two.close(false);
    expect(widthOf(memory.open(HOST, 'core-a', TERM).images)).toBe(10);
  });

  it("drops another backend instance's images, once no view shows them", async () => {
    memory.serves(HOST, 'core-a');
    const hidden = memory.open(HOST, 'core-a', TERM);
    const shown = memory.open(HOST, 'core-a', 'term-2' as TermId);
    const other = memory.open('host-2' as HostId, 'core-a', TERM);
    const pictures: { closed: boolean }[] = [];
    for (const { images } of [hidden, shown, other]) pictures.push(await show(images, 1));
    hidden.close(false);
    other.close(false);
    const closed = () => pictures.map((picture) => picture.closed);
    memory.serves(HOST, 'core-a');
    expect(closed()).toEqual([false, false, false]);
    memory.serves(HOST, 'core-b');
    expect(closed()).toEqual([true, false, false]);
    shown.close(false);
    expect(closed()).toEqual([true, true, false]);
  });

  it('keeps nothing for a terminal without images', () => {
    const lease = memory.open(HOST, 'core-a', TERM);
    lease.close(false);
    expect(memory.open(HOST, 'core-a', TERM).images).not.toBe(lease.images);
  });

  it("bounds the hidden terminals' images with the shown ones", async () => {
    remember(1000);
    const leases = ['a', 'b', 'c'].map((term) => memory.open(HOST, 'core-a', term as TermId));
    const [a, b, c] = leases.map(({ images }) => images);
    if (a === undefined || b === undefined || c === undefined) throw new Error('no leases');
    await show(a, 1);
    await show(b, 1);
    // Drawn last, though hidden since: the other one goes.
    expect(widthOf(a)).toBe(10);
    for (const lease of leases) lease.close(false);
    const again = memory.open(HOST, 'core-a', 'c' as TermId).images;
    await show(again, 1);
    expect([widthOf(a), widthOf(b), widthOf(again)]).toEqual([10, undefined, 10]);
  });
});
