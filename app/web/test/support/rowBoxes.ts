import { vi } from 'vitest';
import { ROW_HEIGHT } from '../../src/renderers/records/table';

/**
 * Gives a table's rows and its scroller the boxes a browser would, since jsdom lays nothing out: a
 * scroller of `height` with the header over its first row, and every other element on screen.
 */
export function rowBoxes(height: number): void {
  const style = document.createElement('style');
  style.textContent = '.records-scroller { overflow-x: auto; overflow-y: auto; }';
  document.body.append(style);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
    return this.classList.contains('records-scroller') ? height : 100;
  });
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(400);
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this.matches('.records-scroller')) return new DOMRect(0, 0, 400, height);
    if (this.matches('.records-head')) return new DOMRect(0, 0, 400, ROW_HEIGHT);
    const row = this.closest<HTMLElement>('[data-position]');
    if (row === null) return new DOMRect(0, 0, 400, 20);
    const scrolled = row.closest('.records-scroller')?.scrollTop ?? 0;
    return new DOMRect(0, ROW_HEIGHT * (Number(row.dataset.position) + 1) - scrolled, 100, ROW_HEIGHT);
  });
}
