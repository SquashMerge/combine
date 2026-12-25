import { afterEach, expect, it, vi } from 'vitest';
import { placeIn, placesOf, rowRead } from '../../src/shell/trackerHold';

/** A list 100 px high at 50, scrolled by `scrolled`: a group's name and rows of 20 px. */
function list(rows: number, scrolled: number, height = 100): HTMLElement {
  const box = document.createElement('div');
  box.innerHTML = `<section data-place="todo">${Array.from({ length: rows }, (_, n) => `<li data-place="${n}" data-open></li>`).join('')}</section>`;
  const rect = (element: Element, top: number, high: number) =>
    vi.spyOn(element, 'getBoundingClientRect').mockImplementation(() => {
      reads += 1;
      return { top, bottom: top + high, height: high } as DOMRect;
    });
  rect(box, height === 0 ? 0 : 50, height);
  box.querySelectorAll('[data-place]').forEach((part, n) => rect(part, height === 0 ? 0 : 50 - scrolled + n * 20, height === 0 ? 0 : 20));
  reads = 0;
  return box;
}
let reads = 0;

afterEach(() => {
  vi.restoreAllMocks();
});

it('an open row is read only while some of it is in sight', () => {
  expect(rowRead(list(2, 0))).toBe('0');
  // The first two end just above the list, or all begin just under it.
  expect(rowRead(list(3, 60))).toBe('2');
  expect(rowRead(list(2, 60))).toBeNull();
  expect(rowRead(list(2, -100))).toBeNull();
  expect(rowRead(list(2, 0, 0))).toBeNull();
});

it('holds the row wanted and those in sight above it, and measures no more', () => {
  const places = placesOf(list(300, 5_920), '299', false);
  expect(places.map(({ place }) => place)).toEqual(['299', '298', '297', '296', '295']);
  expect(places[0]?.top).toBe(80);
  expect(reads).toBeLessThan(10);
  expect(placesOf(list(300, 5_920), '299', true).map(({ place }) => place)).toEqual(['298', '297', '296', '295']);
  // One out of sight itself is held all the same.
  expect(placesOf(list(300, 5_920), '10', false)).toEqual([{ place: '10', top: -5_700 }]);
});

it('takes the last row in sight for a pointer under the rows', () => {
  expect(placeIn(list(300, 1_000), null)).toBe('53');
  expect(reads).toBeLessThan(12);
  expect(placeIn(list(2, 0), 'gone')).toBe('1');
  expect(placeIn(list(2, 0), '0')).toBe('0');
  expect(placeIn(list(2, -100), null)).toBeNull();
});
