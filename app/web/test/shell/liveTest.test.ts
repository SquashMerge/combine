/** The hole an agent's test is seen through goes by what the app did, never by what it was asked (#563). */
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { cutHoles } from '../../src/panels/webCover';
import { ANSWER_WITHIN_MS, LiveTest } from '../../src/shell/liveTest';
import { MemoryAgentTestPort } from '../support/memoryAgentTestPort';

const at = (x: number, y = 100) => ({ x, y, width: 200, height: 100 });
/** A page of the user's, whose hole the test lies over. */
const PAGE = { left: 0, top: 0, right: 1000, bottom: 800 };
let port: MemoryAgentTestPort;
let live: LiveTest;
let ground: HTMLElement;

const answers = async (isThere: boolean) => {
  port.held!.shift()!(isThere);
  await vi.advanceTimersByTimeAsync(0);
};
const want = (test: number, x: number, listed = true) => live.want({ test, place: at(x), listed });
/** The corners of a clip: of each hole its four, after those of the whole. */
const corners = (clip: string) => [...clip.matchAll(/(-?[\d.]+)px (-?[\d.]+)px/g)].map(([, x, y]) => [Number(x), Number(y)] as const);
/** Where the window over the tiles can be seen through: from and to, across. */
const hole = () => {
  // Between its outlines a clip goes back to the corner.
  const points = corners(ground.style.clipPath).filter(([x, y]) => x !== 0 || y !== 0);
  return points.length === 0 ? null : [Math.min(...points.map(([x]) => x)), Math.max(...points.map(([x]) => x))];
};
/** Whether a point is in a hole of the canvas, by the even-odd rule over its boxes. */
const isOpen = (x: number, y = 150) => {
  const clip = document.querySelector<HTMLElement>('.web-canvas')!.style.clipPath;
  const points = corners(clip.slice(clip.indexOf(',')));
  const boxes = points.flatMap(([left, top], i) => {
    const across = points[i + 2];
    return points[i + 4]?.[0] === left && points[i + 4]?.[1] === top && across !== undefined ? [{ left, top, right: across[0], bottom: across[1] }] : [];
  });
  return boxes.filter((box) => x > box.left && x < box.right && y > box.top && y < box.bottom).length % 2 === 1;
};

beforeEach(() => {
  vi.useFakeTimers();
  port = new MemoryAgentTestPort();
  port.held = [];
  live = new LiveTest(port);
  const shell = document.createElement('div');
  ground = document.createElement('div');
  ground.className = 'test-ground';
  ground.getBoundingClientRect = () => new DOMRect(0, 0, 1000, 800);
  shell.append(ground);
  document.body.append(shell);
  cutHoles([PAGE]);
});
afterEach(async () => {
  live.want(null);
  for (let i = 0; i < 5 && port.held!.length > 0; i += 1) await answers(false);
  cutHoles([]);
  vi.useRealTimers();
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

it('opens only once the page is there, and keeps the user’s page shut where it may be', async () => {
  expect(isOpen(150)).toBe(true);
  want(1, 100);
  expect([live.isLive(), hole(), isOpen(150), isOpen(400)]).toEqual([false, null, false, true]);
  await answers(true);
  expect([live.isLive(), hole(), isOpen(150)]).toEqual([true, [100, 300], true]);
});

it('is open while the page is moved only where it is before and after', async () => {
  want(1, 100);
  await answers(true);
  want(1, 150);
  expect([live.isLive(), hole()]).toEqual([true, [150, 300]]);
  // Another move waits for the answer, and the newest is asked then.
  want(1, 170);
  want(1, 180);
  expect([port.watched.length, hole()]).toEqual([2, [180, 300]]);
  // The user's page is shut in all of it.
  expect([isOpen(120), isOpen(320), isOpen(500)]).toEqual([false, false, true]);
  await answers(true);
  expect([port.watched.at(-1)!.place!.x, hole()]).toEqual([180, [180, 350]]);
  await answers(true);
  expect([hole(), isOpen(120), isOpen(320)]).toEqual([[180, 380], true, true]);
  // A place that has nothing of the last one shows nothing until the page is there.
  want(1, 600);
  expect([live.isLive(), hole()]).toEqual([true, null]);
  await answers(true);
  expect(hole()).toEqual([600, 800]);
});

it('closes at once, and gives the user’s page its hole back when the test is gone from there', async () => {
  want(1, 100);
  await answers(true);
  live.want(null);
  expect([live.isLive(), hole(), isOpen(150), port.watched.at(-1)]).toEqual([false, null, false, { test: null, place: null }]);
  await answers(false);
  expect(isOpen(150)).toBe(true);
});

it('shows another test only once it is there instead of the last', async () => {
  want(1, 100);
  await answers(true);
  want(2, 100);
  expect([live.isLive(), hole(), isOpen(150)]).toEqual([false, null, false]);
  await answers(true);
  expect([live.isLive(), hole()]).toEqual([true, [100, 300]]);
});

it('asks anew when the page went or came by itself', async () => {
  want(1, 100, false);
  await answers(false);
  expect(live.isLive()).toBe(false);
  // It may come there as soon as it has its view, before the list tells of it: nothing is open there till
  // the app was told that nobody watches.
  expect(isOpen(150)).toBe(false);
  want(1, 100, false);
  expect(port.watched).toHaveLength(1);
  // It has its view only now.
  want(1, 100, true);
  await answers(true);
  expect(live.isLive()).toBe(true);
  // It crashed: nothing is to be seen where it was until the app has taken that away.
  want(1, 100, false);
  expect([live.isLive(), hole(), isOpen(150), port.watched.length]).toEqual([false, null, false, 3]);
  await answers(false);
  expect([isOpen(150), port.watched.length]).toEqual([false, 3]);
  live.want(null);
  expect(isOpen(150)).toBe(false);
  await answers(false);
  expect(isOpen(150)).toBe(true);
});

it('doesn’t take the answer for a page that went after it', async () => {
  want(1, 100);
  await answers(true);
  want(1, 150);
  want(1, 150, false);
  await answers(true);
  expect([live.isLive(), hole(), isOpen(200), port.watched.length]).toEqual([false, null, false, 3]);
  await answers(false);
  live.want(null);
  await answers(false);
  expect(isOpen(200)).toBe(true);
});

it('moves on with what may be there, of a page that wasn’t', async () => {
  want(1, 100, false);
  await answers(false);
  want(1, 400, false);
  expect([isOpen(150), isOpen(450)]).toEqual([false, false]);
  await answers(false);
  expect([isOpen(150), isOpen(450)]).toEqual([true, false]);
});

it('doesn’t show another under the name of the first when that is chosen again before the answer', async () => {
  want(1, 100);
  await answers(true);
  want(2, 100);
  want(1, 100);
  expect([live.isLive(), hole(), isOpen(150)]).toEqual([false, null, false]);
  await answers(true);
  expect([live.isLive(), hole(), port.watched.at(-1)!.test]).toEqual([false, null, 1]);
  await answers(true);
  expect([live.isLive(), hole()]).toEqual([true, [100, 300]]);
});

it('has pictures and stays shut when the app doesn’t answer, and goes on when it does', async () => {
  vi.spyOn(console, 'debug').mockImplementation(() => undefined);
  const changed = vi.fn();
  live.onChange(changed);
  want(1, 100);
  await answers(true);
  want(1, 150);
  await vi.advanceTimersByTimeAsync(ANSWER_WITHIN_MS - 1);
  expect(live.isLive()).toBe(true);
  await vi.advanceTimersByTimeAsync(1);
  expect([live.isLive(), hole(), isOpen(120), isOpen(320)]).toEqual([false, null, false, false]);
  // It isn't stuck: what is wanted now is asked, and only the last answer counts.
  want(1, 200);
  expect(port.watched).toHaveLength(3);
  await answers(true);
  expect([live.isLive(), isOpen(120)]).toEqual([false, false]);
  await answers(true);
  expect([live.isLive(), hole(), isOpen(120)]).toEqual([true, [200, 400], true]);
  expect(changed).toHaveBeenCalledTimes(3);
  // A call that fails is no answer.
  live.want(null);
  port.watch = () => Promise.reject(new Error('no window'));
  await answers(false);
  want(1, 200);
  await vi.advanceTimersByTimeAsync(0);
  expect([live.isLive(), isOpen(250)]).toEqual([false, false]);
  port.watch = async () => false;
  live.want(null);
  await vi.advanceTimersByTimeAsync(0);
  expect(isOpen(250)).toBe(true);
});

it('asks what is wanted now once an answer stays away, also that nothing is', async () => {
  want(1, 100);
  live.want(null);
  expect(port.watched).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(ANSWER_WITHIN_MS);
  expect([port.watched.at(-1), isOpen(150)]).toEqual([{ test: null, place: null }, false]);
  port.held!.shift();
  await answers(false);
  expect(isOpen(150)).toBe(true);
});

it('tells of the place again when the window is higher, since the app measures from below', async () => {
  want(1, 100);
  await answers(true);
  want(1, 100);
  expect(port.watched).toHaveLength(1);
  vi.stubGlobal('innerHeight', window.innerHeight + 100);
  want(1, 100);
  expect([port.watched.length, hole()]).toEqual([2, [100, 300]]);
  vi.unstubAllGlobals();
});
