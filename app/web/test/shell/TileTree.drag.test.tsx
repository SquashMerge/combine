import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import { TileTree } from '../../src/shell/TileTree';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { firstTab, oneTab } from '../support/memoryLayoutPort';

const TILE_WIDTH = 400;
const TAB_WIDTH = 80;
/** How many tabs fit on one row of a strip before it wraps. */
let tabsPerRow = Infinity;

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) };
}

/** Tiles side by side, 400 px apart: a bar of 40 px rows of 80 px tabs over a 300 px body. */
function geometry(this: Element): DOMRect {
  const tile = this.closest('.tile');
  if (tile === null) return rect(0, 0, 0, 0);
  const left = [...document.querySelectorAll('.tile')].indexOf(tile) * TILE_WIDTH;
  const bar = 40 * Math.max(1, Math.ceil(tile.querySelectorAll('.tab-wrap').length / tabsPerRow));
  if (this.matches('.tile-bar')) return rect(left, 0, TILE_WIDTH, bar);
  if (this.matches('.tile-body')) return rect(left, bar, TILE_WIDTH, 300);
  if (this.matches('.tab-wrap')) {
    const index = [...(this.parentElement?.children ?? [])].indexOf(this);
    const column = index % tabsPerRow;
    return rect(left + column * TAB_WIDTH, 40 * Math.floor(index / tabsPerRow), TAB_WIDTH, 40);
  }
  return rect(left, 0, TILE_WIDTH, bar + 300);
}

type Point = [number, number];
const center = (i: number): Point => [i * TILE_WIDTH + 200, 190];
const leftEdge = (i: number): Point => [i * TILE_WIDTH + 20, 190];
const rightEdge = (i: number): Point => [i * TILE_WIDTH + 380, 190];
const topEdge = (i: number): Point => [i * TILE_WIDTH + 200, 60];
const bottomEdge = (i: number): Point => [i * TILE_WIDTH + 200, 320];
const slotAt = (i: number, k: number): Point => [i * TILE_WIDTH + k * TAB_WIDTH + 10, 20];
const onTab = (i: number, k: number): Point => [i * TILE_WIDTH + k * TAB_WIDTH + 40, 20];
const emptyBar = (i: number): Point => [i * TILE_WIDTH + 390, 20];
const OUTSIDE: Point = [2000, 2000];

const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });

function layoutOf(root?: LayoutNode, readOnly = false): LayoutSnapshot {
  return {
    space: '/work',
    layoutRevision: '1' as DecimalU64,
    tabs: oneTab(root ?? { type: 'split', dir: 'h', ratio: 0.5, a: tile('S', ['a', 'b']), b: tile('T', ['x']) }),
    readOnly,
    error: null,
    dropped: null,
  };
}

interface Options {
  layout?: LayoutSnapshot;
  offline?: 'disconnected';
  busy?: string[];
  draggable?: boolean;
  space?: string;
}

function mount(options: Options = {}) {
  const spies = { onMove: vi.fn(), onSelectTab: vi.fn(), onFocus: vi.fn(), onClose: vi.fn() };
  const port = new MemoryTerminalPort();
  const panelPort = new MemoryPanelPort();
  const tree = ({ layout = layoutOf(), offline, busy, draggable = true, space }: Options) => (
    <TileTree
      layout={layout}
      tab={firstTab(layout)}
      strip={null}
      notice={null}
      error={null}
      focusedTile="S"
      activeTabs={{}}
      onFocus={spies.onFocus}
      onSelectTab={spies.onSelectTab}
      onSplit={vi.fn()}
      onClose={spies.onClose}
      onCloseTab={vi.fn()}
      terminalPort={port}
      panelPort={panelPort}
      offline={offline ?? null}
      {...(space === undefined ? {} : { space: { hostId: 'host-a' as HostId, path: space } })}
      {...(busy === undefined ? {} : { busyPanels: new Set(busy) })}
      {...(draggable ? { onMove: spies.onMove } : {})}
    />
  );
  const view = render(tree(options));
  return { ...spies, view, rerender: (next: Options) => view.rerender(tree(next)) };
}

const tabOf = (panel: string) => document.querySelector(`[role="tab"][data-panel-id="${panel}"]`) as HTMLElement;
const tileOf = (id: string) => document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement;
const barOf = (id: string) => tileOf(id).querySelector('.tile-bar') as HTMLElement;
const shield = () => document.querySelector('.tile-drop-shield');
const preview = () => document.querySelector<HTMLElement>('.tile-drop-preview');
const previewBox = () => {
  const element = preview();
  if (element === null) return null;
  const { left, top, width, height } = element.style;
  return { zone: element.dataset['zone'], left, top, width, height };
};

const press = (element: Element, [clientX, clientY]: Point, button = 0) =>
  fireEvent.pointerDown(element, { pointerId: 1, button, buttons: 1, clientX, clientY });
const move = (element: Element, [clientX, clientY]: Point, buttons = 1) =>
  fireEvent.pointerMove(element, { pointerId: 1, buttons, clientX, clientY });
const lift = (element: Element, [clientX, clientY]: Point) =>
  fireEvent.pointerUp(element, { pointerId: 1, button: 0, buttons: 0, clientX, clientY });
const pointerClick = (element: Element) => fireEvent.click(element, { detail: 1 });

function drag(element: Element, from: Point, to: Point): void {
  press(element, from);
  move(element, to);
}

function dropOn(element: Element, from: Point, to: Point): void {
  drag(element, from, to);
  lift(element, to);
  pointerClick(element);
}

beforeEach(() => {
  tabsPerRow = Infinity;
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(geometry);
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('drag sources', () => {
  it('a tab button drags that one tab, and the release click neither selects nor focuses', () => {
    const { onMove, onSelectTab, onFocus } = mount();
    dropOn(tabOf('b'), onTab(0, 1), center(1));
    expect(onMove.mock.calls).toEqual([[{ kind: 'tab', tile: 'S', panel: 'b' }, { tile: 'T', zone: 'center' }]]);
    expect(onSelectTab).not.toHaveBeenCalled();
    expect(onFocus).not.toHaveBeenCalled();
    expect(shield()).toBeNull();
    pointerClick(tabOf('b'));
    expect(onSelectTab).toHaveBeenCalledWith('S', 'b');
  });

  it('the empty area of a bar or of its tablist drags the whole tile with its shown tab', () => {
    const { onMove, onFocus } = mount();
    dropOn(barOf('S'), emptyBar(0), center(1));
    dropOn(barOf('S').querySelector('[role="tablist"]') as HTMLElement, emptyBar(0), rightEdge(1));
    expect(onMove.mock.calls).toEqual([
      [{ kind: 'tile', tile: 'S', shown: 'a' }, { tile: 'T', zone: 'center' }],
      [{ kind: 'tile', tile: 'S', shown: 'a' }, { tile: 'T', zone: 'right' }],
    ]);
    expect(onFocus).not.toHaveBeenCalled();
  });

  it('the gaps between the bar buttons drag the tile too', () => {
    const { onMove } = mount();
    dropOn(barOf('S').querySelector('.tile-actions') as HTMLElement, emptyBar(0), center(1));
    expect(onMove.mock.calls).toEqual([[{ kind: 'tile', tile: 'S', shown: 'a' }, { tile: 'T', zone: 'center' }]]);
  });

  const selects = () => fireEvent(document.body, new Event('selectstart', { bubbles: true, cancelable: true }));

  it('a press on the empty bar selects no text until it ends', () => {
    mount();
    expect(selects()).toBe(true);
    press(barOf('S'), emptyBar(0));
    expect(selects()).toBe(false);
    move(barOf('S'), center(1));
    expect(selects()).toBe(false);
    lift(barOf('S'), center(1));
    expect(selects()).toBe(true);
  });

  it.each([
    ['a read-only layout', { layout: layoutOf(undefined, true) }],
    ['an offline layout', { offline: 'disconnected' as const }],
    ['an empty tile', { layout: layoutOf(tile('S', [])) }],
  ])('a press on the empty bar of %s selects no text and drags nothing', (_, options) => {
    const { onMove } = mount(options);
    drag(barOf('S'), emptyBar(0), center(1));
    expect(selects()).toBe(false);
    expect(shield()).toBeNull();
    lift(barOf('S'), center(1));
    expect(selects()).toBe(true);
    expect(onMove).not.toHaveBeenCalled();
  });

  it.each([
    ['the same pointer', 1],
    ['another pointer', 2],
  ])('selects text again once a drag loses the window focus, though %s comes back', (_, pointerId) => {
    mount();
    drag(barOf('S'), emptyBar(0), center(1));
    fireEvent.blur(window);
    expect(selects()).toBe(true);
    fireEvent.pointerMove(document.body, { pointerId, buttons: 1, clientX: 0, clientY: 0 });
    expect(selects()).toBe(true);
  });

  it('a new press of any pointer ends the block on selection', () => {
    mount();
    drag(barOf('S'), emptyBar(0), center(1));
    fireEvent.pointerDown(document.body, { pointerId: 2, button: 0, buttons: 1 });
    expect(selects()).toBe(true);
  });

  it('a drag cancelled by Escape, or turned off, selects nothing until its release', () => {
    const { rerender } = mount();
    drag(barOf('S'), emptyBar(0), center(1));
    fireEvent.keyDown(document.body, { key: 'Escape' });
    rerender({ draggable: false });
    expect(selects()).toBe(false);
    lift(barOf('S'), center(1));
    expect(selects()).toBe(true);
  });

  it.each([
    ['a release outside the window', () => fireEvent.pointerUp(window, { pointerId: 1, button: 0, buttons: 0 })],
    ['a move with no button held', () => fireEvent.pointerMove(window, { pointerId: 1, buttons: 0 })],
    ['a pointer cancel', () => fireEvent.pointerCancel(window, { pointerId: 1 })],
    ['the tree unmounting', (view: ReturnType<typeof mount>) => view.view.unmount()],
  ])('%s leaves selection free', (_, end) => {
    const mounted = mount();
    drag(barOf('S'), emptyBar(0), center(1));
    expect(selects()).toBe(false);
    end(mounted);
    expect(selects()).toBe(true);
  });

  it('the bar controls start no drag, and only the primary button does', () => {
    const { onMove } = mount();
    const controls = [
      screen.getAllByRole('button', { name: 'Close tile' })[0],
      screen.getAllByRole('button', { name: 'Split right' })[0],
      screen.getByRole('button', { name: 'Close panel a' }),
    ] as HTMLElement[];
    for (const control of controls) {
      drag(control, emptyBar(0), center(1));
      expect(shield()).toBeNull();
      lift(control, center(1));
    }
    press(tabOf('a'), onTab(0, 0), 2);
    move(tabOf('a'), center(1));
    expect(shield()).toBeNull();
    lift(tabOf('a'), center(1));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('uses pointer events, never HTML5 drag and drop', () => {
    mount();
    expect(document.querySelector('[draggable="true"]')).toBeNull();
  });

  it('short press is a click', () => {
    const { onMove, onSelectTab } = mount();
    const tab = tabOf('b');
    press(tab, onTab(0, 1));
    move(tab, [onTab(0, 1)[0] + 3, 23]);
    expect(shield()).toBeNull();
    lift(tab, onTab(0, 1));
    pointerClick(tab);
    expect(onSelectTab).toHaveBeenCalledWith('S', 'b');
    expect(onMove).not.toHaveBeenCalled();
  });

  it('a move with no button held ends the gesture', () => {
    const { onMove } = mount();
    drag(tabOf('b'), onTab(0, 1), center(1));
    move(tabOf('b'), center(1), 0);
    expect(shield()).toBeNull();
    lift(tabOf('b'), center(1));
    expect(onMove).not.toHaveBeenCalled();
  });
});

describe('the preview', () => {
  it('fills the matching half of the body for an edge, and all of it for the center', () => {
    mount();
    drag(tabOf('b'), onTab(0, 1), rightEdge(1));
    expect(previewBox()).toEqual({ zone: 'right', left: '600px', top: '40px', width: '200px', height: '300px' });
    move(tabOf('b'), bottomEdge(1));
    expect(previewBox()).toEqual({ zone: 'bottom', left: '400px', top: '190px', width: '400px', height: '150px' });
    move(tabOf('b'), center(1));
    expect(previewBox()).toEqual({ zone: 'center', left: '400px', top: '40px', width: '400px', height: '300px' });
    move(tabOf('b'), OUTSIDE);
    expect(preview()).toBeNull();
    expect(shield()).not.toBeNull();
  });

  it('tab strip line', () => {
    const { onMove } = mount();
    drag(tabOf('b'), onTab(0, 1), slotAt(1, 0));
    expect(previewBox()).toEqual({ zone: 'tab', left: '400px', top: '0px', width: '2px', height: '40px' });
    move(tabOf('b'), slotAt(1, 1));
    expect(previewBox()).toEqual({ zone: 'tab', left: '479px', top: '0px', width: '2px', height: '40px' });
    lift(tabOf('b'), slotAt(1, 1));
    expect(onMove).toHaveBeenCalledWith({ kind: 'tab', tile: 'S', panel: 'b' }, { tile: 'T', zone: 'tab', index: 1, order: ['x'] });
  });

  it('draws a slot of a wrapped strip in the row under the pointer, and drops there', () => {
    tabsPerRow = 2;
    const { onMove } = mount({
      layout: layoutOf({
        type: 'split',
        dir: 'h',
        ratio: 0.5,
        a: tile('S', ['a', 'b']),
        b: tile('T', ['x', 'y', 'z']),
      }),
    });
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), [570, 20]);
    expect(previewBox()).toEqual({ zone: 'tab', left: '559px', top: '0px', width: '2px', height: '40px' });
    move(tab, [410, 60]);
    expect(previewBox()).toEqual({ zone: 'tab', left: '400px', top: '40px', width: '2px', height: '40px' });
    move(tab, [490, 60]);
    expect(previewBox()).toEqual({ zone: 'tab', left: '479px', top: '40px', width: '2px', height: '40px' });
    lift(tab, [490, 60]);
    expect(onMove).toHaveBeenCalledWith({ kind: 'tab', tile: 'S', panel: 'b' }, { tile: 'T', zone: 'tab', index: 3, order: ['x', 'y', 'z'] });
  });

  it('follows a layout that changes under a still pointer, and the drop lands where it shows', () => {
    const { onMove, rerender } = mount();
    const withTabs = (tabs: string[]) =>
      layoutOf({ type: 'split', dir: 'h', ratio: 0.5, a: tile('S', ['a', 'b']), b: tile('T', tabs) });
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), slotAt(1, 3));
    expect(previewBox()?.left).toBe('479px');
    rerender({ layout: withTabs(['x', 'y', 'z']) });
    expect(previewBox()?.left).toBe('639px');
    lift(tab, slotAt(1, 3));
    expect(onMove).toHaveBeenCalledWith({ kind: 'tab', tile: 'S', panel: 'b' }, { tile: 'T', zone: 'tab', index: 3, order: ['x', 'y', 'z'] });
  });

  it('drops the preview when the changed layout leaves no move under the pointer', () => {
    const { onMove, rerender } = mount();
    const swapped = layoutOf({ type: 'split', dir: 'h', ratio: 0.5, a: tile('T', ['x']), b: tile('S', ['a', 'b']) });
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    expect(previewBox()?.zone).toBe('center');
    rerender({ layout: swapped });
    expect(preview()).toBeNull();
    expect(shield()).not.toBeNull();
    lift(tabOf('b'), center(1));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('left and top preview their half and drop there', () => {
    const { onMove } = mount();
    const cases = [
      { to: leftEdge(1), zone: 'left', box: { left: '400px', top: '40px', width: '200px', height: '300px' } },
      { to: topEdge(1), zone: 'top', box: { left: '400px', top: '40px', width: '400px', height: '150px' } },
    ];
    for (const { to, zone, box } of cases) {
      drag(tabOf('b'), onTab(0, 1), to);
      expect(previewBox()).toEqual({ zone, ...box });
      lift(tabOf('b'), to);
      expect(onMove).toHaveBeenLastCalledWith({ kind: 'tab', tile: 'S', panel: 'b' }, { tile: 'T', zone });
    }
  });

  it('no-op shows no preview', () => {
    const { onMove } = mount();
    const noOps: [Element, Point, Point][] = [
      [tabOf('b'), onTab(0, 1), center(0)],
      [tabOf('b'), onTab(0, 1), slotAt(0, 2)],
      [tabOf('x'), onTab(1, 0), rightEdge(1)],
      [barOf('S'), emptyBar(0), rightEdge(0)],
      [barOf('S'), emptyBar(0), slotAt(0, 0)],
    ];
    for (const [element, from, to] of noOps) {
      drag(element, from, to);
      expect(shield()).not.toBeNull();
      expect(preview()).toBeNull();
      lift(element, to);
    }
    expect(onMove).not.toHaveBeenCalled();
  });

  it('dims the dragged tab, or the dragged tile, until the drag ends', () => {
    mount();
    drag(tabOf('b'), onTab(0, 1), center(1));
    expect(tabOf('b').getAttribute('data-dragging')).toBe('true');
    expect(tabOf('a').hasAttribute('data-dragging')).toBe(false);
    expect(tileOf('S').hasAttribute('data-dragging')).toBe(false);
    lift(tabOf('b'), center(1));
    expect(tabOf('b').hasAttribute('data-dragging')).toBe(false);
    drag(barOf('S'), emptyBar(0), center(1));
    expect(tileOf('S').getAttribute('data-dragging')).toBe('true');
    expect(tabOf('a').hasAttribute('data-dragging')).toBe(false);
    lift(barOf('S'), center(1));
    expect(tileOf('S').hasAttribute('data-dragging')).toBe(false);
  });

  it('shield covers terminals', () => {
    mount();
    const capture = vi.spyOn(Element.prototype, 'setPointerCapture');
    const tab = tabOf('b');
    press(tab, onTab(0, 1));
    expect(shield()).toBeNull();
    move(tab, center(1));
    expect(shield()?.closest('.tile-drop-layer')?.getAttribute('aria-hidden')).toBe('true');
    expect(capture.mock.contexts).toEqual([tab]);
    expect(capture).toHaveBeenCalledWith(1);
    lift(tab, center(1));
    expect(shield()).toBeNull();
  });
});

describe('when nothing can be dragged', () => {
  const tryDrag = (element: Element, from: Point) => {
    drag(element, from, center(1));
    expect(shield()).toBeNull();
    lift(element, center(1));
  };

  it('empty tile has no tile drag', () => {
    const { onMove } = mount({
      layout: layoutOf({ type: 'split', dir: 'h', ratio: 0.5, a: tile('S', []), b: tile('T', ['x']) }),
    });
    tryDrag(barOf('S'), emptyBar(0));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('offline starts no drag', () => {
    const { onMove, onSelectTab } = mount({ offline: 'disconnected' });
    tryDrag(tabOf('b'), onTab(0, 1));
    tryDrag(barOf('S'), emptyBar(0));
    pointerClick(tabOf('b'));
    expect(onSelectTab).toHaveBeenCalledWith('S', 'b');
    expect(onMove).not.toHaveBeenCalled();
  });

  it('read-only starts no drag', () => {
    const { onMove } = mount({ layout: layoutOf(undefined, true) });
    tryDrag(tabOf('b'), onTab(0, 1));
    tryDrag(barOf('S'), emptyBar(0));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('starts no drag without a move handler', () => {
    mount({ draggable: false });
    tryDrag(tabOf('b'), onTab(0, 1));
  });

  it('busy tab', () => {
    const { onMove } = mount({ busy: ['b'] });
    tryDrag(tabOf('b'), onTab(0, 1));
    expect(onMove).not.toHaveBeenCalled();
    drag(tabOf('a'), onTab(0, 0), center(1));
    expect(shield()).not.toBeNull();
  });
});

describe('cancelling', () => {
  it.each<[string, Options]>([
    ['offline', { offline: 'disconnected' }],
    ['read-only', { layout: layoutOf(undefined, true) }],
  ])('disabled mid-drag: %s', (_name, next) => {
    const { onMove, rerender } = mount();
    drag(tabOf('b'), onTab(0, 1), center(1));
    expect(preview()).not.toBeNull();
    rerender(next);
    expect(shield()).toBeNull();
    expect(preview()).toBeNull();
    rerender({});
    move(tabOf('b'), center(1));
    lift(tabOf('b'), center(1));
    expect(shield()).toBeNull();
    expect(onMove).not.toHaveBeenCalled();
  });

  it('Escape cancels', () => {
    const { onMove, onSelectTab, onFocus } = mount();
    const bubbled = vi.fn();
    window.addEventListener('keydown', bubbled);
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    expect(fireEvent.keyDown(tab, { key: 'Escape' })).toBe(false);
    window.removeEventListener('keydown', bubbled);
    expect(bubbled).not.toHaveBeenCalled();
    expect(shield()).toBeNull();
    expect(tab.hasAttribute('data-dragging')).toBe(false);
    move(tab, rightEdge(1));
    expect(preview()).toBeNull();
    lift(tab, rightEdge(1));
    pointerClick(tab);
    expect(onMove).not.toHaveBeenCalled();
    expect(onSelectTab).not.toHaveBeenCalled();
    expect(onFocus).not.toHaveBeenCalled();
  });

  it('a cancelled tile drag swallows its release click on the bar', () => {
    const { onMove, onFocus } = mount();
    drag(barOf('S'), emptyBar(0), center(1));
    fireEvent.keyDown(barOf('S'), { key: 'Escape' });
    lift(barOf('S'), emptyBar(0));
    pointerClick(barOf('S'));
    expect(onFocus).not.toHaveBeenCalled();
    expect(onMove).not.toHaveBeenCalled();
  });

  it('a changed layout gives a cancelled drag no preview back', () => {
    const { rerender } = mount();
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    fireEvent.keyDown(tab, { key: 'Escape' });
    rerender({});
    expect(shield()).toBeNull();
    expect(preview()).toBeNull();
    lift(tab, center(1));
  });

  it('a change of space cancels a drag, though the new space\'s layout looks the same', () => {
    const { rerender, onMove } = mount({ space: '/work' });
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    rerender({ space: '/work' });
    expect(shield()).not.toBeNull();
    rerender({ space: '/other' });
    expect(shield()).toBeNull();
    move(tab, center(1));
    expect(shield()).toBeNull();
    lift(tab, center(1));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('release outside', () => {
    const { onMove } = mount();
    dropOn(tabOf('b'), onTab(0, 1), OUTSIDE);
    expect(shield()).toBeNull();
    expect(onMove).not.toHaveBeenCalled();
  });

  it.each<[string, () => void]>([
    ['pointercancel', () => fireEvent.pointerCancel(tabOf('b'), { pointerId: 1 })],
    ['blur', () => act(() => void window.dispatchEvent(new Event('blur')))],
  ])('cancel and blur: %s', (_name, cancel) => {
    const { onMove } = mount();
    drag(tabOf('b'), onTab(0, 1), center(1));
    cancel();
    expect(shield()).toBeNull();
    lift(tabOf('b'), center(1));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('other key cancels', () => {
    const { onMove } = mount();
    const seen: string[] = [];
    const listener = (event: KeyboardEvent) => seen.push(`${event.key}:${String(event.defaultPrevented)}`);
    window.addEventListener('keydown', listener);
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    for (const key of ['Meta', 'Shift', 'Control', 'Alt']) fireEvent.keyDown(tab, { key });
    expect(shield()).not.toBeNull();
    fireEvent.keyDown(tab, { key: 'k', metaKey: true });
    window.removeEventListener('keydown', listener);
    expect(seen.at(-1)).toBe('k:false');
    expect(shield()).toBeNull();
    lift(tab, center(1));
    expect(onMove).not.toHaveBeenCalled();
  });
});

describe('the end of a gesture', () => {
  const WINDOW_EVENTS = ['pointermove', 'pointerup', 'pointercancel', 'keydown', 'blur'];

  it.each([
    ['a press', false],
    ['a drag', true],
  ])('unmounting during %s takes its window listeners away', (_name, moved) => {
    const { onMove, view } = mount();
    const added = vi.spyOn(window, 'addEventListener');
    const removed = vi.spyOn(window, 'removeEventListener');
    const tab = tabOf('b');
    press(tab, onTab(0, 1));
    if (moved) move(tab, center(1));
    const listeners = added.mock.calls.filter(([type]) => WINDOW_EVENTS.includes(type));
    expect(listeners.map(([type]) => type)).toEqual(WINDOW_EVENTS);
    view.unmount();
    for (const [type, listener] of listeners) {
      expect(removed.mock.calls.some((call) => call[0] === type && call[1] === listener)).toBe(true);
    }
    lift(document.body, center(1));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('swallows no later click when the drop made none', async () => {
    const { onSelectTab } = mount();
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    lift(tab, center(1));
    await act(() => new Promise<void>((resolve) => setTimeout(resolve, 0)));
    pointerClick(tab);
    expect(onSelectTab).toHaveBeenCalledWith('S', 'b');
  });

  it('releases the pointer capture when a drag ends', () => {
    mount();
    const release = vi.spyOn(Element.prototype, 'releasePointerCapture');
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    expect(release).not.toHaveBeenCalled();
    lift(tab, center(1));
    expect(release.mock.contexts).toEqual([tab]);
    expect(release).toHaveBeenCalledWith(1);
  });

  it('releases the pointer capture as soon as a drag is cancelled, before the pointer goes up', () => {
    mount();
    const release = vi.spyOn(Element.prototype, 'releasePointerCapture');
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    fireEvent.keyDown(tab, { key: 'Escape' });
    expect(release.mock.contexts).toEqual([tab]);
    lift(tab, center(1));
    expect(release).toHaveBeenCalledTimes(1);
  });

  it('neither drops nor ends on the release of another pointer', () => {
    const { onMove } = mount();
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    fireEvent.pointerUp(tab, { pointerId: 2, button: 0, buttons: 0, clientX: center(1)[0], clientY: center(1)[1] });
    expect(onMove).not.toHaveBeenCalled();
    expect(shield()).not.toBeNull();
    lift(tab, center(1));
    expect(onMove).toHaveBeenCalledTimes(1);
  });
});

describe('a second mouse button', () => {
  // As a browser reports a chord: a button change while another stays down is a pointermove.
  const chordMove = (element: Element, [clientX, clientY]: Point, button: number, buttons: number) =>
    fireEvent.pointerMove(element, { pointerId: 1, button, buttons, clientX, clientY });
  const secondaryUp = (element: Element, [clientX, clientY]: Point) =>
    fireEvent.pointerUp(element, { pointerId: 1, button: 2, buttons: 0, clientX, clientY });
  const toT = [
    { kind: 'tab', tile: 'S', panel: 'b' },
    { tile: 'T', zone: 'center' },
  ];

  it.each([
    ['', false],
    [' after the capture is lost', true],
  ])('releasing the primary button first drops where it was released%s', (_name, lost) => {
    const { onMove } = mount();
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    chordMove(tab, center(1), 2, 3);
    if (lost) fireEvent.lostPointerCapture(tab, { pointerId: 1 });
    chordMove(document.body, center(1), 0, 2);
    expect(shield()).toBeNull();
    chordMove(document.body, leftEdge(0), -1, 2);
    secondaryUp(document.body, leftEdge(0));
    expect(onMove.mock.calls).toEqual([toT]);
  });

  it.each<[string, (tab: Element) => void]>([
    ['a move shows the primary button already up', (tab) => chordMove(tab, rightEdge(1), -1, 2)],
    ['only the secondary release arrives', (tab) => secondaryUp(tab, rightEdge(1))],
  ])('drops nothing when %s', (_name, end) => {
    const { onMove } = mount();
    const tab = tabOf('b');
    drag(tab, onTab(0, 1), center(1));
    fireEvent.lostPointerCapture(tab, { pointerId: 1 });
    end(tab);
    expect(shield()).toBeNull();
    secondaryUp(document.body, center(1));
    expect(onMove).not.toHaveBeenCalled();
  });
});
