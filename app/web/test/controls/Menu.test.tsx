import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { useRef, useState } from 'react';
import { expect, it, vi } from 'vitest';
import { Menu, MenuItem } from '../../src/controls/Menu';

function Shell({ onPick = () => undefined, start = 'item' }: { onPick?: (what: string) => void; start?: 'item' | 'list' }) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  return (
    <div>
      <textarea aria-label="Terminal" />
      <button ref={button} type="button" onClick={() => setOpen(!open)}>Add</button>
      <Menu open={open} onClose={() => setOpen(false)} button={button} label="Add" start={start}>
        <MenuItem onPick={() => { onPick('shell'); setOpen(false); }}>Shell</MenuItem>
        <MenuItem disabled onPick={() => onPick('gone')}>Gone</MenuItem>
        <MenuItem onPick={() => { onPick(`claude, focus on ${document.activeElement?.getAttribute('aria-label')}`); setOpen(false); }}>Claude</MenuItem>
      </Menu>
    </div>
  );
}
const terminal = () => screen.getByRole('textbox', { name: 'Terminal' });
/** A key on whatever has the focus now. */
const key = (name: string) => fireEvent.keyDown(document.activeElement!, { key: name });
/** What a press does: the button takes no focus. */
const press = () => {
  const button = screen.getByRole('button', { name: 'Add', hidden: true });
  if (fireEvent.mouseDown(button)) button.focus();
  fireEvent.click(button, { detail: 1 });
};

it.each(['item', 'list'] as const)('has the focus as soon as it is there (%s), so nothing typed reaches the terminal', (start) => {
  render(<Shell start={start} />);
  terminal().focus();
  press();
  // No wait: the next key is already the menu's.
  expect(screen.getByRole('menu').contains(document.activeElement)).toBe(true);
  key('c');
  key('l');
  expect(document.activeElement?.textContent).toBe('Claude');
});

it('gives the focus back before a pick acts, and takes no disabled item', () => {
  const onPick = vi.fn();
  render(<Shell onPick={onPick} />);
  terminal().focus();
  press();
  fireEvent.click(screen.getByRole('menuitem', { name: 'Gone' }));
  expect(screen.getByRole('menu')).toBeTruthy();
  fireEvent.click(screen.getByRole('menuitem', { name: 'Claude' }));
  expect(onPick.mock.calls).toEqual([['claude, focus on Terminal']]);
  expect(screen.queryByRole('menu')).toBeNull();
  expect(document.activeElement).toBe(terminal());
});

it('moves with the arrows, and closes with Escape', async () => {
  render(<Shell />);
  screen.getByRole('button', { name: 'Add' }).focus();
  key('ArrowDown');
  expect(document.activeElement?.textContent).toBe('Shell');
  key('ArrowUp');
  await waitFor(() => expect(document.activeElement?.textContent).toBe('Claude'));
  key('Escape');
  expect(screen.queryByRole('menu')).toBeNull();
  expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Add' }));
});

it('closes with a press on its button or elsewhere, and as the window loses the focus', () => {
  render(<Shell />);
  terminal().focus();
  for (const leave of [press, () => { fireEvent.pointerDown(document.body); fireEvent.mouseDown(document.body); fireEvent.click(document.body); }, () => fireEvent.blur(window)]) {
    press();
    expect(screen.getByRole('menu')).toBeTruthy();
    leave();
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(terminal());
  }
});

it('lets a shortcut of the app through with the focus back where it was, and keeps every other key', () => {
  const heard: string[] = [];
  const listen = (event: KeyboardEvent) => heard.push(`${event.key} ${document.activeElement?.getAttribute('aria-label')}`);
  window.addEventListener('keydown', listen);
  render(<Shell />);
  terminal().focus();
  press();
  fireEvent.keyDown(document.activeElement!, { key: 'c' });
  fireEvent.keyDown(document.activeElement!, { key: 'k', metaKey: true });
  window.removeEventListener('keydown', listen);
  expect(heard).toEqual(['k Terminal']);
  expect(screen.queryByRole('menu')).toBeNull();
});

it('takes a held key for no pick', () => {
  const onPick = vi.fn();
  render(<Shell onPick={onPick} />);
  press();
  fireEvent.keyDown(document.activeElement!, { key: 'Enter', repeat: true });
  fireEvent.keyDown(document.activeElement!, { key: ' ', repeat: true });
  expect(onPick).not.toHaveBeenCalled();
  expect(screen.getByRole('menu')).toBeTruthy();
});

it('keeps its presses from what is around its button', () => {
  const around = vi.fn();
  render(<div onPointerDown={around} onMouseDown={around} onClick={around} onContextMenu={around}><Shell /></div>);
  press();
  around.mockClear();
  const item = screen.getByRole('menuitem', { name: 'Shell' });
  for (const event of ['pointerDown', 'mouseDown', 'contextMenu', 'click'] as const) fireEvent[event](item);
  expect(around).not.toHaveBeenCalled();
  expect(screen.queryByRole('menu')).toBeNull();
});
