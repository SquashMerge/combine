import { describe, expect, it } from 'vitest';
import {
  POPUP_EDGES,
  POPUP_MIN,
  type PopupBox,
  type PopupEdge,
  keepPopup,
  movePopup,
  nudgePopup,
  parsePopupBox,
  parsePopupBoxes,
  placePopup,
  resizePopup,
} from '../../src/model/popupBox';
import type { Rect } from '../../src/model/tileDrop';
import rules from '../fixtures/popup-box-rules.json';

const ROOM = { width: 1200, height: 800 };
const MIN = { width: 300, height: 200 };
const START: Rect = { left: 200, top: 100, width: 600, height: 500 };
const rect = (left: number, top: number, width: number, height: number): Rect => ({ left, top, width, height });

describe('moving a popup', () => {
  it('follows the pointer and stops at the margin on every side', () => {
    expect(movePopup(START, 30, -40, ROOM)).toEqual(rect(230, 60, 600, 500));
    expect(movePopup(START, -5000, -5000, ROOM)).toEqual(rect(12, 12, 600, 500));
    expect(movePopup(START, 5000, 5000, ROOM)).toEqual(rect(588, 288, 600, 500));
  });

  it('never changes the size, not even of a popup larger than the room', () => {
    expect(movePopup(rect(8, 8, 1190, 790), 100, 100, ROOM)).toEqual(rect(12, 12, 1190, 790));
  });
});

describe('resizing a popup', () => {
  const pulled: Record<PopupEdge, Rect> = {
    n: rect(200, 120, 600, 480), s: rect(200, 100, 600, 520), w: rect(210, 100, 590, 500), e: rect(200, 100, 610, 500),
    nw: rect(210, 120, 590, 480), ne: rect(200, 120, 610, 480), sw: rect(210, 100, 590, 520), se: rect(200, 100, 610, 520),
  };
  it.each(POPUP_EDGES)('%s moves only its own sides', (edge) => {
    expect(resizePopup(START, edge, 10, 20, ROOM, MIN)).toEqual(pulled[edge]);
  });

  it.each(POPUP_EDGES)('%s stops at the window and at the least size, with the other side still', (edge) => {
    for (const by of [-5000, 5000]) {
      const got = resizePopup(START, edge, by, by, ROOM, MIN);
      expect(got.left).toBeGreaterThanOrEqual(12);
      expect(got.top).toBeGreaterThanOrEqual(12);
      expect(got.left + got.width).toBeLessThanOrEqual(1188);
      expect(got.top + got.height).toBeLessThanOrEqual(788);
      expect(got.width).toBeGreaterThanOrEqual(300);
      expect(got.height).toBeGreaterThanOrEqual(200);
      if (edge.includes('w')) expect(got.left + got.width).toBe(800);
      else expect(got.left).toBe(200);
      if (edge.includes('n')) expect(got.top + got.height).toBe(600);
      else expect(got.top).toBe(100);
    }
  });

  it('in a window under the least size, the window wins', () => {
    expect(resizePopup(rect(12, 12, 200, 100), 'se', 500, 500, { width: 250, height: 150 }, MIN)).toEqual(rect(12, 12, 226, 126));
  });
});

describe('drawing a kept box', () => {
  const box: PopupBox = { left: 500, top: 300, width: 900, height: 700 };
  const own = { width: 640, height: 320 };

  it('is clamped to the window and comes back when the window grows', () => {
    const before = { ...box };
    expect(placePopup(box, own, { width: 1600, height: 1100 }, MIN)).toEqual(rect(500, 300, 900, 700));
    expect(placePopup(box, own, ROOM, MIN)).toEqual(rect(288, 88, 900, 700));
    expect(placePopup(box, own, { width: 500, height: 400 }, MIN)).toEqual(rect(12, 12, 476, 376));
    expect(box).toEqual(before);
    expect(placePopup(box, own, { width: 1600, height: 1100 }, MIN)).toEqual(rect(500, 300, 900, 700));
  });

  it("keeps the popup's own size on an axis never resized, also under the least size", () => {
    expect(placePopup({ ...box, width: null, height: null }, { width: 250, height: 90 }, ROOM, MIN)).toEqual(rect(500, 300, 250, 90));
    expect(placePopup({ ...box, height: null }, { width: 1, height: 600 }, ROOM, MIN)).toEqual(rect(288, 188, 900, 600));
  });
});

describe('what is kept of a change', () => {
  it('a move keeps only the place, and a resize only its axis', () => {
    expect(keepPopup(null, START, movePopup(START, 10, 0, ROOM))).toEqual({ left: 210, top: 100, width: null, height: null });
    expect(keepPopup(null, START, resizePopup(START, 'w', 10, 0, ROOM, MIN))).toEqual({ left: 210, top: 100, width: 590, height: null });
    expect(keepPopup(null, START, resizePopup(START, 's', 0, 10, ROOM, MIN))).toEqual({ left: 200, top: 100, width: null, height: 510 });
  });

  it('nothing changed gives back what was kept', () => {
    const stored: PopupBox = { left: 1, top: 2, width: 3, height: 4 };
    expect(keepPopup(stored, START, { ...START })).toBe(stored);
    expect(keepPopup(null, START, { ...START })).toBeNull();
  });

  it('a change made in a small window keeps the rest of the larger box', () => {
    const stored: PopupBox = { left: 700, top: 500, width: 900, height: 700 };
    const small = { width: 700, height: 500 };
    const shown = placePopup(stored, { width: 1, height: 1 }, small, MIN);
    expect(shown).toEqual(rect(12, 12, 676, 476));
    expect(keepPopup(stored, shown, resizePopup(shown, 'e', -100, 0, small, MIN))).toEqual({ left: 12, top: 500, width: 576, height: 700 });
  });

  it('is never negative, though a popup wider than the window begins left of it', () => {
    const small = { width: 380, height: 500 };
    const start = rect(-2, 40, 384, 402);
    expect(keepPopup(null, start, resizePopup(start, 's', 0, 30, small, MIN))).toEqual({ left: 0, top: 40, width: null, height: 432 });
    expect(keepPopup(null, rect(40, -6, 300, 300), rect(50, -6, 300, 300))).toEqual({ left: 50, top: 0, width: null, height: null });
  });

  it('is in whole pixels', () => {
    const start = rect(120.5, 44.25, 960, 711.5);
    expect(keepPopup(null, start, resizePopup(start, 'ne', -10, 20, ROOM, MIN))).toEqual({ left: 121, top: 64, width: 950, height: 692 });
  });
});

describe('the keyboard', () => {
  it('arrows resize, move with the modifier, and take larger steps', () => {
    expect(nudgePopup(START, 'ArrowRight', false, false, ROOM, MIN)).toEqual(rect(200, 100, 610, 500));
    expect(nudgePopup(START, 'ArrowUp', false, true, ROOM, MIN)).toEqual(rect(200, 100, 600, 450));
    expect(nudgePopup(START, 'ArrowLeft', true, false, ROOM, MIN)).toEqual(rect(190, 100, 600, 500));
    expect(nudgePopup(START, 'ArrowDown', true, true, ROOM, MIN)).toEqual(rect(200, 150, 600, 500));
    expect(nudgePopup(START, 'Enter', false, false, ROOM, MIN)).toBeNull();
  });

  it('grows on to the other side at the edge of the window, and stops at the least size', () => {
    expect(nudgePopup(rect(588, 100, 600, 500), 'ArrowRight', false, false, ROOM, MIN)).toEqual(rect(578, 100, 610, 500));
    expect(nudgePopup(rect(200, 100, 305, 500), 'ArrowLeft', false, true, ROOM, MIN)).toEqual(rect(200, 100, 300, 500));
    // The other axis stays as it is, though it is under the least size.
    expect(nudgePopup(rect(200, 100, 600, 90), 'ArrowRight', false, false, ROOM, MIN)).toEqual(rect(200, 100, 610, 90));
  });
});

describe('stored boxes', () => {
  it('reads a box, with or without a size', () => {
    expect(parsePopupBox({ left: 12, top: 40, width: 900, height: 600 })).toEqual({ left: 12, top: 40, width: 900, height: 600 });
    expect(parsePopupBox({ left: 0, top: 0 })).toEqual({ left: 0, top: 0, width: null, height: null });
  });

  // The app's Rust side drops the same ones (`state/popups.rs`).
  it.each(rules.good)('%j is a box', (value) => {
    expect(parsePopupBox(value)).not.toBeNull();
  });
  it.each(rules.bad)('%j is no box', (value) => {
    expect(parsePopupBox(value)).toBeNull();
  });

  it("a bad box doesn't take the other popup's with it", () => {
    const good = { left: 1, top: 2, width: null, height: null };
    expect(parsePopupBoxes({ detail: 'wide', records: good, other: good })).toEqual({ records: good });
    expect(parsePopupBoxes(null)).toEqual({});
    expect(parsePopupBoxes('x')).toEqual({});
  });

  it('the least sizes fit a small laptop window', () => {
    for (const { width, height } of Object.values(POPUP_MIN)) expect([width < 640, height <= 400]).toEqual([true, true]);
  });
});
