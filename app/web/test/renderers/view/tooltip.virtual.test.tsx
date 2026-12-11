import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { drawPiece } from '../../../src/renderers/view/pieces';
import { View } from '../../../src/renderers/view/View';

vi.mock(import('../../../src/renderers/view/pieces'), { spy: true });

const actual = await vi.importActual<typeof import('../../../src/renderers/view/pieces')>(
  '../../../src/renderers/view/pieces',
);
const ROW = 28;
let live = 0;

beforeEach(() => {
  live = 0;
  // Count each drawn cell piece's tooltip site until it is retired.
  vi.mocked(drawPiece).mockImplementation((...args) => {
    const drawn = actual.drawPiece(...args);
    live += 1;
    let retired = false;
    return {
      element: drawn.element,
      retire: () => {
        if (!retired) live -= 1;
        retired = true;
        drawn.retire();
      },
    };
  });
});

afterEach(() => {
  vi.mocked(drawPiece).mockReset();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function viewport() {
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (this: HTMLElement) {
    return this.isConnected ? 640 : 0;
  });
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
    if (!this.isConnected) return 0;
    if (this.classList.contains('records-scroller')) return 84;
    return this.classList.contains('combine-view__table') ? 120 : 0;
  });
}

it('scrolling a virtual view table back and forth keeps only the window\'s cell tooltip sites', async () => {
  viewport();
  const records = Array.from({ length: 400 }, (_, i) => ({ t: `row ${i}` }));
  render(<View
    view={{ node: 'table', columns: [{ label: 'T', cell: { node: 'text', value: '/t', tooltip: 'Tip {/t}' } }] }}
    records={records} nowMs={0} zone={0}
  />);
  await screen.findByRole('grid');
  const scroller = document.querySelector<HTMLElement>('.records-scroller')!;
  const shown = () => document.querySelectorAll('[role="gridcell"] > *').length;
  const inWindow = shown();
  expect(inWindow).toBeGreaterThan(0);
  expect(inWindow).toBeLessThan(40);
  expect(live).toBe(inWindow);
  for (const top of [300, 0, 300, 0, 150, 390, 0]) {
    await act(async () => {
      scroller.scrollTop = top * ROW;
      fireEvent.scroll(scroller);
    });
    expect(shown()).toBeLessThan(40);
    expect(live).toBe(shown());
  }
  // The scrolls drew far more cells than the window holds; all but the window's were retired.
  expect(vi.mocked(drawPiece).mock.calls.length).toBeGreaterThan(4 * inWindow);
});

it('a scroll whose paint only removes rows still retires their cell tooltip sites', async () => {
  viewport();
  const records = Array.from({ length: 400 }, (_, i) => ({ t: `row ${i}` }));
  render(<View
    view={{ node: 'table', columns: [{ label: 'T', cell: { node: 'text', value: '/t', tooltip: 'Tip {/t}' } }] }}
    records={records} nowMs={0} zone={0}
  />);
  await screen.findByRole('grid');
  const scroller = document.querySelector<HTMLElement>('.records-scroller')!;
  const shown = () => document.querySelectorAll('[role="gridcell"] > *').length;
  const scrollTo = (top: number) => act(async () => {
    scroller.scrollTop = top;
    fireEvent.scroll(scroller);
    await new Promise((done) => setTimeout(done, 0));
  });
  const atTop = shown();
  await scrollTo(2 * ROW);
  expect(shown()).toBeGreaterThan(atTop);
  expect(live).toBe(shown());
  const calls = vi.mocked(drawPiece).mock.calls.length;
  // Back at the top the window shrinks at its bottom and keeps every row it still shows.
  await scrollTo(0);
  expect(vi.mocked(drawPiece).mock.calls.length).toBe(calls);
  expect(shown()).toBe(atTop);
  expect(live).toBe(shown());
});
