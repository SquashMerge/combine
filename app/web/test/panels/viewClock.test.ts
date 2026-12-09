import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { subscribeViewClock } from '../../src/panels/viewClock';

const stops: (() => void)[] = [];

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(58_500);
});

afterEach(() => {
  stops.splice(0).forEach((stop) => stop());
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function listen(boundary: number) {
  const notify = vi.fn<(nowMs: number) => void>();
  const stop = subscribeViewClock(boundary, notify);
  stops.push(stop);
  return { notify, stop, samples: () => notify.mock.calls.flat() };
}

it('shares one timer and one sample per wake, and notifies only due Views', () => {
  const young = listen(60_200);
  const mature = listen(40_000);
  expect(young.samples()).toEqual([58_500]);
  expect(mature.samples()).toEqual([58_500]);
  expect(vi.getTimerCount()).toBe(1);
  const sample = vi.spyOn(Date, 'now');
  vi.advanceTimersByTime(2_500);
  expect(sample).toHaveBeenCalledTimes(3);
  expect(young.samples()).toEqual([58_500, 59_000, 60_000, 61_000]);
  expect(mature.samples()).toEqual([58_500, 60_000]);
  expect(vi.getTimerCount()).toBe(1);
  vi.advanceTimersByTime(59_000);
  expect(sample).toHaveBeenCalledTimes(4);
  expect(young.samples()).toEqual([58_500, 59_000, 60_000, 61_000, 120_000]);
  expect(mature.samples()).toEqual([58_500, 60_000, 120_000]);
});

it('uses seconds even for a future input and leaves only the mature wake after teardown', () => {
  const future = listen(240_001);
  const mature = listen(40_000);
  vi.advanceTimersByTime(500);
  expect(future.samples()).toEqual([58_500, 59_000]);
  expect(mature.samples()).toEqual([58_500]);
  future.stop();
  vi.advanceTimersByTime(2_000);
  expect(future.samples()).toEqual([58_500, 59_000]);
  expect(mature.samples()).toEqual([58_500, 60_000]);
  expect(vi.getTimerCount()).toBe(1);
  mature.stop();
  expect(vi.getTimerCount()).toBe(0);
});
