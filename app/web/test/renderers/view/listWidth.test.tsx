import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { View } from '../../../src/renderers/view/View';
import { panelSites } from '../../support/siteAccess';
import { geometry } from '../../support/viewGeometry';

const HEIGHT = 384;
const LIST = { node: 'list', item: { node: 'text', value: '/name' } };
const RECORDS = Array.from({ length: 120 }, (_, index) => ({ name: `Row ${index}` }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** Rows of one to twelve lines of 16px, more of them the narrower the panel is. */
const heightAt = (index: number, width: number) => 12 + 16 * Math.ceil((1 + (index * 7) % 23) * 110 / width);

const viewport = () => screen.getByTestId<HTMLDivElement>('view-list');
const row = (index: number) => viewport().querySelector<HTMLElement>(`li[data-view-index="${index}"]`);
/** How far below the panel's top the row starts; undefined when it isn't mounted. */
const offsetOf = (index: number) => {
  const drawn = row(index);
  return drawn === null ? undefined : parseFloat(drawn.style.top) - viewport().scrollTop;
};

function show(sites?: ReturnType<ReturnType<typeof panelSites>['view']>, held?: string) {
  const sized = geometry({
    width: 420, height: HEIGHT, clamp: true, size: (index): number => heightAt(index, sized.dimensions.width),
  });
  const interaction = {
    enabled: () => true, send: () => undefined, selection: { pointer: '/name', held, canClear: () => true },
  };
  const view = <View view={LIST} records={RECORDS} nowMs={0} zone={0} {...(sites === undefined ? {} : { sites })}
    {...(held === undefined ? {} : { interaction })} />;
  const drawn = render(view);
  const settle = () => { for (let pass = 0; pass < 3; pass += 1) sized.notify(); };
  settle();
  return {
    ...drawn, sized, settle,
    scroll(to: number) {
      viewport().scrollTop = to;
      fireEvent.scroll(viewport());
      settle();
    },
    widen(width: number) {
      sized.dimensions.width = width;
      settle();
    },
  };
}

/** Reads on, a part of the panel at a time, to a row that starts a little above the panel's top. */
function readTo(list: ReturnType<typeof show>, index: number, above = 9): void {
  for (let step = 0; step < 100 && (row(index) === null || offsetOf(index)! > 0); step += 1) {
    list.scroll(viewport().scrollTop + 200);
  }
  list.scroll(viewport().scrollTop + offsetOf(index)! + above);
  expect(offsetOf(index)).toBe(-above);
}

const kept = { 'with nothing kept': () => undefined, 'as a panel keeps it': () => panelSites().view((at) => `k${at}`) };
const cases = Object.entries(kept);

it.each(cases)('keeps the row at the top where it is at every width, %s', (_name, sites) => {
  const list = show(sites());
  readTo(list, 85);
  for (const width of [300, 420, 380, 340, 300, 240, 900, 420]) {
    list.widen(width);
    expect(offsetOf(85), `${width}px`).toBe(-9);
  }
});

it.each(cases)('keeps the end of a row that got too short to reach the panel in sight, %s', (_name, sites) => {
  const list = show(sites());
  // 21 lines at 120px, and two at 1,300.
  list.widen(120);
  readTo(list, 85, 250);
  list.widen(1_300);
  expect(offsetOf(85)! + heightAt(85, 1_300)).toBe(28);
  list.widen(120);
  expect(offsetOf(85)).toBe(-250);
});

it.each(cases)('leaves a scroll after a new width where the user put it, %s', (_name, sites) => {
  const list = show(sites());
  readTo(list, 85);
  list.widen(300);
  const at = viewport().scrollTop - 57;
  list.scroll(at);
  expect(viewport().scrollTop).not.toBe(at + 57);
  const first = [...viewport().querySelectorAll<HTMLElement>('li')].find((each) => parseFloat(each.style.top) > viewport().scrollTop)!;
  const index = Number(first.dataset.viewIndex);
  const before = offsetOf(index);
  // The next width holds the row that is at the top by then.
  list.widen(260);
  list.widen(300);
  expect(offsetOf(index)).toBe(before);
});

it('keeps a selected row in sight, rather than the row at the top, when only a scrollbar takes width', () => {
  // The list's own box stays as wide as it was.
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(420);
  const list = show(undefined, 'Row 87');
  const inSight = () => offsetOf(87)! < HEIGHT && offsetOf(87)! + heightAt(87, list.sized.dimensions.width) > 0;
  list.scroll(viewport().scrollTop + offsetOf(87)! - 330);
  expect([offsetOf(87), inSight()]).toEqual([330, true]);
  list.widen(240);
  expect(inSight()).toBe(true);
});

it('keeps the end of a row it comes back to in sight when the row got too short meanwhile', () => {
  const list = show(panelSites().view((at) => `k${at}`));
  list.widen(120);
  readTo(list, 85, 250);
  list.sized.dimensions.height = 0;
  list.settle();
  list.sized.dimensions.width = 1_300;
  list.sized.dimensions.height = HEIGHT;
  list.settle();
  expect(offsetOf(85)! + heightAt(85, 1_300)).toBe(28);
  list.widen(120);
  expect(offsetOf(85)).toBe(-250);
});

it('comes back to its row when it was narrowed while hidden', () => {
  const list = show(panelSites().view((at) => `k${at}`));
  readTo(list, 85);
  list.sized.dimensions.height = 0;
  list.settle();
  viewport().scrollTop = 0;
  list.sized.dimensions.width = 300;
  list.settle();
  list.sized.dimensions.height = HEIGHT;
  list.settle();
  expect(offsetOf(85)).toBe(-9);
});

/** The last row, taller than it is placed by, hangs over the end, which a browser counts as content. */
function overhang(): void {
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(function (this: Element) {
    const rows = this.classList.contains('combine-view__list-scroll') ? this.firstElementChild as HTMLElement : null;
    return rows === null ? 0 : parseFloat(rows.style.height) + 60;
  });
}

it('takes the browser shortening the scroll for no act of the user while the last row hangs over the end', () => {
  const sites = panelSites().view((at) => `k${at}`);
  const list = show(sites);
  readTo(list, 85);
  overhang();
  for (const width of [300, 420, 240]) {
    list.widen(width);
    expect(offsetOf(85), `${width}px`).toBe(-9);
    expect(sites.site('')!.read()!.place).toMatchObject({ key: 'k/85', offset: -9 });
  }
});

it('stores a selected row in view as the place at a new width, not the row it holds at the top', () => {
  const sites = panelSites().view((at) => `k${at}`);
  const list = show(sites, 'Row 86');
  readTo(list, 85);
  expect(sites.site('')!.read()!.place!.key).toBe('k/86');
  list.widen(380);
  expect(offsetOf(85)).toBe(-9);
  expect(sites.site('')!.read()!.place).toMatchObject({ key: 'k/86', offset: offsetOf(86) });
});

it('leaves a list nobody moved so when the browser shortens its scroll', () => {
  const sites = panelSites().view((at) => `k${at}`);
  const list = show(sites, 'Row 85');
  expect(viewport().scrollTop).toBeGreaterThan(2_000);
  expect(sites.site('')!.read()!.moved).toBe(false);
  overhang();
  list.widen(300);
  list.widen(240);
  expect(sites.site('')!.read()!.moved).toBe(false);
});
