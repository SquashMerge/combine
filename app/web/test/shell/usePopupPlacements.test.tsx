import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { PopupBox, PopupBoxes } from '../../src/model/popupBox';
import { POPUP_WRITE_MS, usePopupPlacements } from '../../src/shell/usePopupPlacements';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';

const BIG: PopupBox = { left: 12, top: 12, width: 1400, height: 900 };
const MOVED: PopupBox = { left: 40, top: 60, width: null, height: null };

beforeEach(() => vi.useFakeTimers());
afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); });

const start = async (port: MemoryClientStatePort) => {
  const { result } = renderHook(() => usePopupPlacements(port));
  await act(async () => {});
  return result;
};

it('keeps each popup’s own place across a restart, and forgets one put back', async () => {
  const port = new MemoryClientStatePort();
  let popups = await start(port);
  expect([popups.current.detail.box, popups.current.records.box]).toEqual([null, null]);
  act(() => { popups.current.detail.onBox(BIG); popups.current.records.onBox(MOVED); });
  expect([popups.current.detail.box, popups.current.records.box]).toEqual([BIG, MOVED]);
  act(() => vi.advanceTimersByTime(POPUP_WRITE_MS));
  popups = await start(port);
  expect([popups.current.detail.box, popups.current.records.box]).toEqual([BIG, MOVED]);
  act(() => popups.current.detail.onBox(null));
  act(() => vi.advanceTimersByTime(POPUP_WRITE_MS));
  popups = await start(port);
  expect([popups.current.detail.box, popups.current.records.box]).toEqual([null, MOVED]);
});

it('keeps the Tracker’s popup where it is left, but not across a restart', async () => {
  const port = new MemoryClientStatePort();
  const popups = await start(port);
  act(() => popups.current.tracker.onBox(MOVED));
  act(() => vi.advanceTimersByTime(POPUP_WRITE_MS));
  expect([popups.current.tracker.box, popups.current.detail.box]).toEqual([MOVED, null]);
  expect(port.popupWrites).toEqual([]);
  act(() => popups.current.tracker.onBox(null));
  expect(popups.current.tracker.box).toBeNull();
});

it('writes a run of changes once', async () => {
  const port = new MemoryClientStatePort();
  const popups = await start(port);
  for (const left of [10, 20, 30]) act(() => popups.current.detail.onBox({ ...MOVED, left }));
  act(() => vi.advanceTimersByTime(POPUP_WRITE_MS));
  expect(port.popupWrites).toEqual([{ popup: 'detail', place: { ...MOVED, left: 30 } }]);
});

it('a change made before the read is done wins over it, for its own popup', async () => {
  const port = new MemoryClientStatePort();
  let answer!: (boxes: PopupBoxes) => void;
  vi.spyOn(port, 'loadPopups').mockReturnValue(new Promise((resolve) => { answer = resolve; }));
  const popups = await start(port);
  act(() => popups.current.detail.onBox(null));
  await act(async () => answer({ detail: BIG, records: MOVED }));
  expect([popups.current.detail.box, popups.current.records.box]).toEqual([null, MOVED]);
});

it('goes on without the file when it can’t be read or written', async () => {
  const port = new MemoryClientStatePort();
  const failed = vi.spyOn(console, 'error').mockImplementation(() => {});
  vi.spyOn(port, 'loadPopups').mockRejectedValue(new Error('no'));
  vi.spyOn(port, 'setPopup').mockRejectedValue(new Error('no'));
  const popups = await start(port);
  act(() => popups.current.detail.onBox(BIG));
  await act(async () => { vi.advanceTimersByTime(POPUP_WRITE_MS); });
  expect(popups.current.detail.box).toEqual(BIG);
  expect(failed).toHaveBeenCalledTimes(2);
});
