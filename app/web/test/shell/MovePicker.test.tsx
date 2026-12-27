import { fireEvent, render, screen, within } from '@testing-library/react';
import { oneTab } from '../support/memoryLayoutPort';
import { describe, expect, it, vi } from 'vitest';
import type { LayoutNode } from '../../src/model/layout';
import { type DragSource, type DropTarget, MOVE_TOO_LARGE_NOTICE, moveTargets } from '../../src/model/tileDrop';
import { MovePicker } from '../../src/shell/MovePicker';
import { focusAsAPressDoes } from '../support/focusAsAPressDoes';

const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });

const ROOT = split(tile('S', ['a', 'b']), split(tile('T', ['x']), tile('E', [])));
const TAB: DragSource = { kind: 'tab', tile: 'S', panel: 'a' };
const SIDES = ['New tile on the left', 'New tile on the right', 'New tile above', 'New tile below'];

interface Setup {
  root?: LayoutNode;
  source?: DragSource;
  keyHeld?: boolean;
  accept?: boolean;
}

function mount({ root = ROOT, source = TAB, keyHeld = false, accept = true }: Setup = {}) {
  const opener = document.body.appendChild(document.createElement('button'));
  const onPick = vi.fn<(target: DropTarget, opener: Element | null) => boolean>(() => accept);
  const onClose = vi.fn();
  const element = (next: LayoutNode) => (
    <MovePicker
      source={source}
      groups={moveTargets(oneTab(next), source)}
      nameOf={(panel) => panel.toUpperCase()}
      keyHeld={keyHeld}
      onPick={onPick}
      onClose={onClose}
    />
  );
  opener.focus();
  const view = render(element(root));
  return { opener, onPick, onClose, unmount: view.unmount, update: (next: LayoutNode) => view.rerender(element(next)) };
}

const groups = () =>
  screen.getAllByRole('group', { name: /^Tile / }).map((group) => [
    group.querySelector('h3')?.textContent,
    within(group)
      .queryAllByRole('button')
      .map((button) => button.textContent),
  ]);
const option = (tileId: string, label: string) =>
  document.querySelector(`[data-picker-option="${tileId}:${label}"]`) as HTMLButtonElement;
const cancel = () => screen.getByRole('button', { name: 'Cancel' });
const key = (name: string, init: object = {}) => fireEvent.keyDown(document.activeElement as Element, { key: name, ...init });

describe('MovePicker', () => {
  it('options', () => {
    mount();
    expect(screen.getByRole('dialog', { name: 'Move A to' })).not.toBeNull();
    expect(groups()).toEqual([
      ['Tile 1: A (current)', [...SIDES, 'One place right']],
      ['Tile 2: X', [...SIDES, 'Into this tile']],
      ['Tile 3: empty', [...SIDES, 'Into this tile']],
    ]);
  });

  it('a tile source is titled for the tile and lists nothing under its own tile', () => {
    mount({ source: { kind: 'tile', tile: 'S', shown: 'a' } });
    expect(screen.getByRole('dialog', { name: 'Move this tile to' })).not.toBeNull();
    expect(groups()[0]).toEqual(['Tile 1: A (current)', []]);
  });

  it('a too-large option is disabled with its reason, stays focusable and does nothing', () => {
    const many = Array.from({ length: 30 }, (_, i) => `p${String(i)}`);
    const { onPick, onClose } = mount({
      root: split(tile('S', many), tile('T', ['x'])),
      source: { kind: 'tile', tile: 'S', shown: 'p0' },
    });
    const large = option('T', 'New tile on the right');
    expect(large.getAttribute('aria-disabled')).toBe('true');
    expect(large.disabled).toBe(false);
    expect(document.getElementById(large.getAttribute('aria-describedby') as string)?.textContent).toBe(
      MOVE_TOO_LARGE_NOTICE,
    );
    expect(document.activeElement).toBe(option('T', 'Into this tile'));
    large.focus();
    fireEvent.click(large);
    expect(onPick).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it('keyboard', () => {
    const { onPick, onClose, opener } = mount();
    expect(document.activeElement).toBe(option('S', 'New tile on the left'));
    key('ArrowUp');
    expect(document.activeElement).toBe(option('E', 'Into this tile'));
    key('ArrowDown');
    key('ArrowDown');
    expect(document.activeElement).toBe(option('S', 'New tile on the right'));
    key('Tab', { shiftKey: true });
    key('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(cancel());
    key('Tab');
    expect(document.activeElement).toBe(option('S', 'New tile on the left'));
    key('ArrowDown');
    // Enter on a focused button clicks it, with no pointer detail.
    fireEvent.click(document.activeElement as Element, { detail: 0 });
    expect(onPick).toHaveBeenCalledExactlyOnceWith({ tile: 'S', zone: 'right' }, opener);
    expect(onClose).toHaveBeenCalledOnce();
  });

  it('keyboard refuses a held key and auto-repeat', () => {
    const { onPick } = mount({ keyHeld: true });
    const first = option('S', 'New tile on the left');
    expect(fireEvent.keyDown(first, { key: 'Enter', repeat: true })).toBe(false);
    fireEvent.click(first, { detail: 0 });
    expect(onPick).not.toHaveBeenCalled();
    fireEvent.keyUp(first, { key: 'Enter' });
    fireEvent.click(first, { detail: 0 });
    expect(onPick).toHaveBeenCalledOnce();
  });

  it('cancel returns focus', () => {
    const ways = [
      () => key('Escape'),
      () => fireEvent.click(cancel()),
      () => fireEvent.click(document.querySelector('.confirm-backdrop') as Element),
    ];
    for (const way of ways) {
      const { opener, onPick, onClose, unmount } = mount();
      way();
      expect(document.activeElement).toBe(opener);
      expect(onClose).toHaveBeenCalledOnce();
      expect(onPick).not.toHaveBeenCalled();
      unmount();
      opener.remove();
    }
  });

  it('cancel returns focus when the shell drops the dialog', () => {
    const { opener, unmount } = mount();
    unmount();
    expect(document.activeElement).toBe(opener);
  });

  it('a refused pick keeps the dialog open', () => {
    const { onPick, onClose } = mount({ accept: false });
    fireEvent.click(option('T', 'Into this tile'));
    expect(onPick).toHaveBeenCalledOnce();
    expect(onClose).not.toHaveBeenCalled();
  });

  it('keeps the focus inside when the focused option goes', () => {
    const { update } = mount();
    option('T', 'Into this tile').focus();
    update(split(tile('S', ['a', 'b']), tile('E', [])));
    expect(document.activeElement).toBe(option('S', 'New tile on the left'));
  });
});

describe('MovePicker after a press on its own text', () => {
  it('keeps the arrows, the Tab trap and Escape, and returns the focus', () => {
    const opener = document.body.appendChild(document.createElement('button'));
    opener.focus();
    const onClose = vi.fn();
    render(
      <MovePicker source={TAB} groups={moveTargets(oneTab(ROOT), TAB)} nameOf={(panel) => panel} onPick={() => true} onClose={onClose} />,
    );
    const dialog = screen.getByRole('dialog');
    // As the app's shell is: a focusable ancestor, which a press lands on if the dialog can't take it.
    (dialog.parentElement?.parentElement as HTMLElement).tabIndex = -1;
    const options = [...dialog.querySelectorAll<HTMLElement>('[data-picker-option]')];
    const buttons = [...dialog.querySelectorAll<HTMLElement>('button')];
    const afterPress = (name: string, init: object = {}) => {
      focusAsAPressDoes(screen.getByRole('heading', { name: 'Move a to' }));
      fireEvent.keyDown(document.activeElement as Element, { key: name, ...init });
      return document.activeElement;
    };
    expect(afterPress('ArrowDown')).toBe(options[0]);
    expect(afterPress('ArrowUp')).toBe(options[options.length - 1]);
    expect(afterPress('Tab')).toBe(buttons[0]);
    expect(afterPress('Tab', { shiftKey: true })).toBe(buttons[buttons.length - 1]);
    afterPress('Escape');
    expect(onClose).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(opener);
  });
});
