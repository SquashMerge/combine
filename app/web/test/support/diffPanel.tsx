import { fireEvent, render, screen } from '@testing-library/react';
import { expect } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { PanelSites, type PopupSites } from '../../src/panels/panelViewMemory';
import { View } from '../../src/renderers/view/View';
import type { ViewInteraction } from '../../src/renderers/view/viewInteraction';
import type { ViewSites } from '../../src/renderers/view/viewSites';
import { diffBox, geometry } from './viewGeometry';

export const DIFF = {
  node: 'diff', patch: '/patch', path: '/path', status: '/status', additions: '/additions', deletions: '/deletions',
};
export const DIFFS = { node: 'list', item: DIFF };
export const HEIGHT = 600;

export interface FileRecord extends Record<string, unknown> {
  path: string;
  patch: string;
}

/** `lines` context lines from 1, with a changed pair at every tenth. */
export function patch(lines: number, id = 'a1a1a1a..b1b1b1b'): string {
  const body = Array.from({ length: lines }, (_, i) => (i % 10 === 4
    ? [`-old ${i + 1}`, `+new ${i + 1}`] : [` line ${i + 1}`])).flat();
  return [`index ${id} 100644`, `@@ -1,${lines} +1,${lines} @@`, ...body, ''].join('\n');
}

export const file = (index: number, lines = 100, id?: string): FileRecord =>
  ({ path: `src/file-${index}.ts`, patch: patch(lines, id) });
export const files = (count: number, lines?: number) => Array.from({ length: count }, (_, i) => file(i, lines));

const lineHeight = (row: HTMLElement) => (row.closest('[data-wrap]') === null ? 18 : 36);

function laidOut(row: HTMLElement): number {
  const lines = row.querySelector<HTMLElement>('.combine-view__diff-lines');
  const last = lines?.lastElementChild as HTMLElement | null | undefined;
  const box = last == null ? null : diffBox(last, lineHeight);
  const own = row.querySelector<HTMLElement>('.combine-view__diff');
  return (box === null ? own === null ? 28 : diffBox(own, lineHeight)!.height : box.top + box.height) + (box === null || row.querySelector('.combine-view__diff-more') === null ? 0 : 36);
}

/** A list of diffs laid out as the stylesheet would. */
export const layOut = (options: Parameters<typeof geometry>[0] = {}) => geometry({
  width: 640, height: HEIGHT, clamp: true, line: lineHeight, size: (_index, row) => laidOut(row), ...options,
});
export type Layout = ReturnType<typeof layOut>;

export const show = (records: readonly unknown[], view: unknown = DIFFS, interaction?: ViewInteraction, sites?: ViewSites) =>
  <View view={view} records={records} nowMs={0} zone={0} interaction={interaction} sites={sites} />;

/** Lets measurements and the renders they cause settle. */
export function settle(layout: Layout): void {
  for (let pass = 0; pass < 3; pass += 1) layout.notify();
}

export const viewport = () => screen.getByTestId<HTMLDivElement>('view-list');
export const row = (index: number) =>
  viewport().querySelector<HTMLLIElement>(`:scope > ul > li[data-view-index="${index}"]`)!;
export const header = (index: number) => row(index).querySelector<HTMLElement>('h3')!;
export const foldButton = (index: number) => header(index).querySelector<HTMLButtonElement>('button[aria-expanded]')!;
export const isOpen = (index: number) => foldButton(index).getAttribute('aria-expanded') === 'true';
export const lineAt = (index: number, n: number) =>
  row(index)?.querySelector<HTMLElement>(`.combine-view__diff-row[data-new-line="${n}"]`) ?? null;
/** Where the element sits below the top of the list. */
export const offsetOf = (element: Element | null) => element!.getBoundingClientRect().top;
/** Where the file's row is laid out in the list. */
export const placeOf = (index: number) => parseFloat(row(index).style.top);

export function scroll(to: number): void {
  viewport().scrollTop = to;
  fireEvent.scroll(viewport());
}

/** Puts line `n` of file `index` just under its stuck header, and returns where it is. */
export function read(layout: Layout, index: number, n: number): number {
  for (let pass = 0; pass < 4; pass += 1) {
    const element = lineAt(index, n);
    scroll(element === null
      ? (row(index) === null ? index * 2_000 : placeOf(index) + n * 19.8) : viewport().scrollTop + offsetOf(element) - 28);
    settle(layout);
  }
  expect(offsetOf(lineAt(index, n))).toBe(28);
  return 28;
}

/** Puts the file's header at the top of the list. */
export function toTop(layout: Layout, index: number): void {
  for (let pass = 0; pass < 2; pass += 1) {
    scroll(placeOf(index));
    settle(layout);
  }
  expect(offsetOf(header(index))).toBe(0);
}

/** A list with a panel's memory, as a panel draws it. */
export function remembered(records: readonly { path: string }[], stored?: unknown) {
  const sites = new PanelSites('host' as HostId, '/work', 'panel', () => undefined, stored);
  const site = () => sites.site('kind', '');
  const kept: ViewSites = { site, pending: () => sites.pending, keyAt: (at) => records[Number(at.slice(1))]!.path };
  return {
    sites, site, kept,
    draw: () => render(show(records, DIFFS, undefined, kept)),
  };
}

/** What the diff tab of this popup keeps, each time the tab is drawn. */
export function popupTab(popup: PopupSites): ViewSites {
  const own = popup.diff(popup.panel('host' as HostId, '/work', '@detail/1/2').site('kind', ''));
  return { site: (path) => (path === '' ? own : undefined), opened: popup.opened, pending: () => null, keyAt: () => null };
}
