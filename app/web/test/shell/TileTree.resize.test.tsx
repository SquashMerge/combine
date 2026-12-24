import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import type { DecimalU64 } from '../../src/model/ids';
import { OFFLINE_TITLE } from '../../src/shell/offlineLayout';
import { READ_ONLY_TITLE, TileTree } from '../../src/shell/TileTree';
import { NUDGE_DEBOUNCE_MS } from '../../src/shell/useSplitResize';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { firstTab, oneTab } from '../support/memoryLayoutPort';

const split = (ratio: number, dir: 'h' | 'v' = 'h'): LayoutNode => ({
  type: 'split',
  dir,
  ratio,
  a: { type: 'tile', id: 't1', panels: [], active: null },
  b: { type: 'tile', id: 't2', panels: [], active: null },
});

function snapshot(root: LayoutNode, readOnly = false): LayoutSnapshot {
  return {
    space: '/work',
    layoutRevision: '1' as DecimalU64,
    tabs: oneTab(root),
    readOnly,
    error: null,
    dropped: null,
  };
}

interface MountOptions {
  ratio?: number;
  dir?: 'h' | 'v';
  readOnly?: boolean;
  offline?: 'disconnected' | null;
}

/** The split is 808 px along its axis and its divider 8 px, so the two sides share 800 px: the limits are 0.2 and 0.8 for `h`, 0.15 and 0.85 for `v`. */
function mount({ ratio = 0.25, dir = 'h', readOnly = false, offline = null }: MountOptions = {}) {
  const onSetRatio = vi.fn();
  const handlers = {
    onFocus: vi.fn(),
    onSelectTab: vi.fn(),
    onSplit: vi.fn(),
    onClose: vi.fn(),
    onSetRatio,
    terminalPort: new MemoryTerminalPort(),
  };
  const tree = (root: LayoutNode, flags: Pick<MountOptions, 'readOnly' | 'offline'> = { readOnly, offline }) => (
    <TileTree
      layout={snapshot(root, flags.readOnly)}
      tab={firstTab(snapshot(root, flags.readOnly))}
      strip={null}
      notice={null}
      error={null}
      focusedTile="t1"
      activeTabs={{}}
      offline={flags.offline ?? null}
      {...handlers}
    />
  );
  const view = render(tree(split(ratio, dir)));
  const divider = screen.getByRole('separator');
  const box = (width: number, height: number) => () => ({ width, height }) as DOMRect;
  const horizontal = dir === 'h';
  (divider.parentElement as HTMLElement).getBoundingClientRect = box(horizontal ? 808 : 100, horizontal ? 100 : 808);
  divider.getBoundingClientRect = box(horizontal ? 8 : 100, horizontal ? 100 : 8);
  const flexes = () =>
    [...(divider.parentElement as HTMLElement).querySelectorAll(':scope > .split-pane')].map(
      (pane) => (pane as HTMLElement).style.flex,
    );
  return {
    onSetRatio,
    divider,
    flexes,
    rerender: (next: number, flags?: Pick<MountOptions, 'readOnly' | 'offline'>) =>
      view.rerender(tree(split(next, dir), flags)),
    rerenderRoot: (root: LayoutNode) => view.rerender(tree(root)),
  };
}

const down = (divider: HTMLElement, x: number) =>
  fireEvent.pointerDown(divider, { pointerId: 1, button: 0, clientX: x, clientY: x });
const move = (divider: HTMLElement, x: number) =>
  fireEvent.pointerMove(divider, { pointerId: 1, clientX: x, clientY: x });
const up = (divider: HTMLElement, x: number) =>
  fireEvent.pointerUp(divider, { pointerId: 1, clientX: x, clientY: x });

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('split divider', () => {
  it('is a separator with its orientation and the ratio as a percentage', () => {
    const { divider } = mount({ ratio: 0.25 });
    expect(divider.getAttribute('aria-orientation')).toBe('vertical');
    expect(divider.getAttribute('aria-valuenow')).toBe('25');
    expect(divider.tabIndex).toBe(0);
  });

  it('is horizontal for a stacked split', () => {
    const { divider } = mount({ dir: 'v' });
    expect(divider.getAttribute('aria-orientation')).toBe('horizontal');
  });

  describe('dragging', () => {
    it('follows the pointer, and sends one set_ratio over the split leaves on release', () => {
      const { divider, onSetRatio, flexes } = mount({ ratio: 0.25 });
      down(divider, 100);
      move(divider, 200);
      move(divider, 300);
      expect(flexes()).toEqual(['0.5 1 0px', '0.5 1 0px']);
      expect(divider.getAttribute('aria-valuenow')).toBe('50');
      up(divider, 300);
      expect(onSetRatio).toHaveBeenCalledTimes(1);
      expect(onSetRatio).toHaveBeenCalledWith(['t1', 't2'], 0.5, expect.any(Function));
    });

    it('sends no set_ratio while the pointer is down', () => {
      const { divider, onSetRatio } = mount();
      down(divider, 100);
      for (const x of [120, 160, 220, 260, 400]) move(divider, x);
      expect(onSetRatio).not.toHaveBeenCalled();
      vi.advanceTimersByTime(10_000);
      expect(onSetRatio).not.toHaveBeenCalled();
    });

    it('clamps so neither side drops below the minimum', () => {
      const { divider, onSetRatio, flexes } = mount({ ratio: 0.5 });
      down(divider, 400);
      move(divider, 5000);
      expect(flexes()).toEqual(['0.8 1 0px', expect.stringMatching(/^0\.19999\d* 1 0px$|^0\.2 1 0px$/)]);
      up(divider, 5000);
      expect(onSetRatio).toHaveBeenLastCalledWith(['t1', 't2'], 0.8, expect.any(Function));
      down(divider, 400);
      move(divider, -5000);
      up(divider, -5000);
      expect(onSetRatio).toHaveBeenLastCalledWith(['t1', 't2'], 0.2, expect.any(Function));
    });

    it('sends nothing for a press that never moved', () => {
      const { divider, onSetRatio } = mount();
      down(divider, 100);
      up(divider, 100);
      expect(onSetRatio).not.toHaveBeenCalled();
    });

    it('sends nothing when the drag ends where the split started', () => {
      const { divider, onSetRatio } = mount();
      down(divider, 100);
      move(divider, 300);
      move(divider, 100);
      up(divider, 100);
      expect(onSetRatio).not.toHaveBeenCalled();
    });

    it('sends nothing when the pointer is cancelled, and falls back to the pushed ratio', () => {
      const { divider, onSetRatio, flexes } = mount();
      down(divider, 100);
      move(divider, 300);
      fireEvent.pointerCancel(divider, { pointerId: 1 });
      expect(onSetRatio).not.toHaveBeenCalled();
      expect(flexes()[0]).toBe('0.25 1 0px');
    });

    it('keeps its own ratio when the layout pushes another mid-drag, and sends it on release', () => {
      const { divider, onSetRatio, flexes, rerender } = mount({ ratio: 0.25 });
      down(divider, 100);
      move(divider, 300);
      rerender(0.7);
      expect(flexes()[0]).toBe('0.5 1 0px');
      up(divider, 300);
      expect(onSetRatio).toHaveBeenCalledWith(['t1', 't2'], 0.5, expect.any(Function));
    });

    it('takes the pushed ratio once its own change has been applied', () => {
      const { divider, flexes, rerender } = mount({ ratio: 0.25 });
      down(divider, 100);
      move(divider, 300);
      up(divider, 300);
      expect(flexes()[0]).toBe('0.5 1 0px');
      rerender(0.5);
      expect(flexes()[0]).toBe('0.5 1 0px');
      rerender(0.6);
      expect(flexes()[0]).toBe('0.6 1 0px');
    });

    it('falls back to the pushed ratio when the change is refused', () => {
      const { divider, onSetRatio, flexes } = mount({ ratio: 0.25 });
      down(divider, 100);
      move(divider, 300);
      up(divider, 300);
      expect(flexes()[0]).toBe('0.5 1 0px');
      const onRefused = onSetRatio.mock.calls[0]?.[2] as () => void;
      act(() => onRefused());
      expect(flexes()[0]).toBe('0.25 1 0px');
      expect(divider.getAttribute('aria-valuenow')).toBe('25');
    });

    it('keeps a newer drag preview when an earlier change is refused', () => {
      const { divider, onSetRatio, flexes } = mount({ ratio: 0.25 });
      down(divider, 100);
      move(divider, 300);
      up(divider, 300);
      const refuseFirst = onSetRatio.mock.calls[0]?.[2] as () => void;
      down(divider, 300);
      move(divider, 380);
      expect(flexes()[0]).toBe('0.6 1 0px');
      act(() => refuseFirst());
      expect(flexes()[0]).toBe('0.6 1 0px');
      up(divider, 380);
      expect(onSetRatio).toHaveBeenCalledTimes(2);
      const refuseSecond = onSetRatio.mock.calls[1]?.[2] as () => void;
      act(() => refuseSecond());
      expect(flexes()[0]).toBe('0.25 1 0px');
    });

    it('lets a refusal that arrives during a press that never moves put the pushed ratio back', () => {
      const { divider, onSetRatio, flexes } = mount({ ratio: 0.5 });
      down(divider, 100);
      move(divider, 172);
      up(divider, 172);
      expect(flexes()[0]).toBe('0.59 1 0px');
      const refuse = onSetRatio.mock.calls[0]?.[2] as () => void;
      down(divider, 172);
      act(() => refuse());
      up(divider, 172);
      expect(flexes()[0]).toBe('0.5 1 0px');
      expect(onSetRatio).toHaveBeenCalledTimes(1);
    });

    it('cancels a drag, sending nothing, when the split it addresses changes', () => {
      const { divider, onSetRatio, flexes, rerenderRoot } = mount({ ratio: 0.25 });
      down(divider, 100);
      move(divider, 300);
      rerenderRoot({
        type: 'split',
        dir: 'v',
        ratio: 0.4,
        a: split(0.25),
        b: { type: 'tile', id: 't3', panels: [], active: null },
      });
      expect(divider.getAttribute('aria-orientation')).toBe('horizontal');
      expect(flexes()[0]).toBe('0.4 1 0px');
      up(divider, 300);
      expect(onSetRatio).not.toHaveBeenCalled();
    });

    it('does not cancel a drag for a push that changes only the ratio', () => {
      const { divider, onSetRatio, rerender } = mount({ ratio: 0.25 });
      down(divider, 100);
      move(divider, 300);
      rerender(0.3);
      up(divider, 300);
      expect(onSetRatio).toHaveBeenCalledWith(['t1', 't2'], 0.5, expect.any(Function));
    });

    it('uses the vertical axis for a stacked split', () => {
      const { divider, onSetRatio } = mount({ dir: 'v', ratio: 0.5 });
      down(divider, 0);
      fireEvent.pointerMove(divider, { pointerId: 1, clientX: 900, clientY: 80 });
      fireEvent.pointerUp(divider, { pointerId: 1, clientX: 900, clientY: 80 });
      expect(onSetRatio).toHaveBeenCalledWith(['t1', 't2'], 0.6, expect.any(Function));
    });

    it('does not take the focus', () => {
      const { divider } = mount();
      const notPrevented = fireEvent.mouseDown(divider);
      expect(notPrevented).toBe(false);
      expect(fireEvent.pointerDown(divider, { pointerId: 1, button: 0, clientX: 1 })).toBe(false);
      expect(document.activeElement).toBe(document.body);
    });
  });

  describe('keyboard', () => {
    it('nudges with the arrows, a bigger step with Shift, and sends one debounced set_ratio', () => {
      const { divider, onSetRatio } = mount({ ratio: 0.5 });
      fireEvent.keyDown(divider, { key: 'ArrowRight' });
      expect(divider.getAttribute('aria-valuenow')).toBe('52');
      fireEvent.keyDown(divider, { key: 'ArrowRight', shiftKey: true });
      expect(divider.getAttribute('aria-valuenow')).toBe('62');
      fireEvent.keyDown(divider, { key: 'ArrowLeft' });
      expect(divider.getAttribute('aria-valuenow')).toBe('60');
      expect(onSetRatio).not.toHaveBeenCalled();
      act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
      expect(onSetRatio).toHaveBeenCalledTimes(1);
      expect(onSetRatio.mock.calls[0]?.slice(0, 2)).toEqual([['t1', 't2'], expect.closeTo(0.6, 10)]);
    });

    it('still sends a pending nudge when a press on the divider never moves', () => {
      const { divider, onSetRatio } = mount({ ratio: 0.48 });
      fireEvent.keyDown(divider, { key: 'ArrowRight' });
      down(divider, 100);
      up(divider, 100);
      act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
      expect(onSetRatio).toHaveBeenCalledTimes(1);
      expect(onSetRatio.mock.calls[0]?.slice(0, 2)).toEqual([['t1', 't2'], expect.closeTo(0.5, 10)]);
    });

    it('moves a stacked split with Up and Down only', () => {
      const { divider, onSetRatio } = mount({ dir: 'v', ratio: 0.5 });
      fireEvent.keyDown(divider, { key: 'ArrowRight' });
      fireEvent.keyDown(divider, { key: 'ArrowLeft' });
      act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
      expect(onSetRatio).not.toHaveBeenCalled();
      fireEvent.keyDown(divider, { key: 'ArrowUp', shiftKey: true });
      expect(divider.getAttribute('aria-valuenow')).toBe('40');
      act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
      expect(onSetRatio).toHaveBeenCalledTimes(1);
    });

    it('jumps to the limits with Home and End', () => {
      const { divider, onSetRatio } = mount({ ratio: 0.5 });
      fireEvent.keyDown(divider, { key: 'Home' });
      expect(divider.getAttribute('aria-valuenow')).toBe('20');
      act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
      expect(onSetRatio).toHaveBeenLastCalledWith(['t1', 't2'], 0.2, expect.any(Function));
      fireEvent.keyDown(divider, { key: 'End' });
      expect(divider.getAttribute('aria-valuenow')).toBe('80');
      act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
      expect(onSetRatio).toHaveBeenLastCalledWith(['t1', 't2'], 0.8, expect.any(Function));
    });

    it('stops at the limit', () => {
      const { divider } = mount({ ratio: 0.78 });
      fireEvent.keyDown(divider, { key: 'ArrowRight', shiftKey: true });
      expect(divider.getAttribute('aria-valuenow')).toBe('80');
    });

    it('leaves other keys alone', () => {
      const { divider, onSetRatio } = mount();
      expect(fireEvent.keyDown(divider, { key: 'Enter' })).toBe(true);
      expect(fireEvent.keyDown(divider, { key: 'ArrowRight', metaKey: true })).toBe(true);
      act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
      expect(onSetRatio).not.toHaveBeenCalled();
    });
  });

  describe('double-click', () => {
    it('resets the split to 50/50 with one set_ratio', () => {
      const { divider, onSetRatio, flexes } = mount({ ratio: 0.25 });
      down(divider, 100);
      up(divider, 100);
      down(divider, 100);
      up(divider, 100);
      fireEvent.doubleClick(divider);
      expect(flexes()[0]).toBe('0.5 1 0px');
      expect(onSetRatio).toHaveBeenCalledTimes(1);
      expect(onSetRatio).toHaveBeenCalledWith(['t1', 't2'], 0.5, expect.any(Function));
    });

    it('sends nothing for a split that is already even', () => {
      const { divider, onSetRatio } = mount({ ratio: 0.5 });
      fireEvent.doubleClick(divider);
      expect(onSetRatio).not.toHaveBeenCalled();
    });
  });

  describe.each([
    ['offline', { offline: 'disconnected' as const }, OFFLINE_TITLE.disconnected],
    ['read-only', { readOnly: true }, READ_ONLY_TITLE],
  ])('while the layout is %s', (_name, options, title) => {
    it('is disabled, and nothing moves or sends', () => {
      const { divider, onSetRatio, flexes } = mount({ ratio: 0.25, ...options });
      expect(divider.getAttribute('aria-disabled')).toBe('true');
      expect(divider.getAttribute('title')).toBe(title);
      expect(divider.hasAttribute('tabindex')).toBe(false);
      down(divider, 100);
      move(divider, 300);
      up(divider, 300);
      fireEvent.keyDown(divider, { key: 'ArrowRight' });
      fireEvent.keyDown(divider, { key: 'End' });
      fireEvent.doubleClick(divider);
      act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
      expect(onSetRatio).not.toHaveBeenCalled();
      expect(flexes()[0]).toBe('0.25 1 0px');
    });
  });

  it('drops a change in progress when the layout goes offline', () => {
    const { divider, onSetRatio, flexes, rerender } = mount({ ratio: 0.25 });
    fireEvent.keyDown(divider, { key: 'ArrowRight' });
    expect(flexes()[0]).toBe('0.27 1 0px');
    rerender(0.25, { offline: 'disconnected' });
    act(() => vi.advanceTimersByTime(NUDGE_DEBOUNCE_MS));
    expect(onSetRatio).not.toHaveBeenCalled();
    expect(flexes()[0]).toBe('0.25 1 0px');
  });
});
