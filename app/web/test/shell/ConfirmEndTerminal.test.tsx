import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { ConfirmEndTerminal } from '../../src/shell/ConfirmEndTerminal';

function mount(keyHeld = true) {
  const onConfirm = vi.fn();
  const onCancel = vi.fn();
  render(<ConfirmEndTerminal keyHeld={keyHeld} onConfirm={onConfirm} onCancel={onCancel} />);
  return {
    onConfirm,
    onCancel,
    end: screen.getByRole('button', { name: 'End' }),
    cancel: screen.getByRole('button', { name: 'Cancel' }),
  };
}

describe('ConfirmEndTerminal', () => {
  it('asks End terminal? with Its program will be stopped., Cancel and a danger End', () => {
    const { end } = mount();
    const dialog = screen.getByRole('alertdialog', { name: 'End terminal?' });
    expect(dialog.textContent).toContain('Its program will be stopped.');
    expect(end.className).toBe('button-danger');
    expect(screen.getByRole('button', { name: 'Cancel' }).className).toBe('');
  });

  it('focuses Cancel and gives the focus back on close', () => {
    const opener = document.createElement('button');
    document.body.append(opener);
    opener.focus();
    const view = render(<ConfirmEndTerminal onConfirm={() => undefined} onCancel={() => undefined} />);
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Cancel' }));
    view.unmount();
    expect(document.activeElement).toBe(opener);
    opener.remove();
  });

  it('with keyHeld a keyboard click is ignored until Enter is released, a fresh press, or a blur', () => {
    const held = mount();
    fireEvent.click(held.end, { detail: 0 });
    expect(held.onConfirm).not.toHaveBeenCalled();
    fireEvent.keyUp(document.body, { key: 'Enter' });
    fireEvent.click(held.end, { detail: 0 });
    expect(held.onConfirm).toHaveBeenCalledTimes(1);
  });

  it('a fresh press ends the hold, and so does a blur', () => {
    const pressed = mount();
    fireEvent.keyDown(document.body, { key: 'Enter' });
    fireEvent.click(pressed.end, { detail: 0 });
    expect(pressed.onConfirm).toHaveBeenCalledTimes(1);
    document.body.innerHTML = '';
    const blurred = mount();
    fireEvent.blur(window);
    fireEvent.click(blurred.end, { detail: 0 });
    expect(blurred.onConfirm).toHaveBeenCalledTimes(1);
  });

  it('a pointer click answers at once', () => {
    const { end, cancel, onConfirm, onCancel } = mount();
    fireEvent.click(end, { detail: 1 });
    fireEvent.click(cancel, { detail: 1 });
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it('auto-repeat never answers', () => {
    const { end, cancel } = mount(false);
    expect(fireEvent.keyDown(cancel, { key: 'Enter', repeat: true })).toBe(false);
    expect(fireEvent.keyDown(end, { key: ' ', repeat: true })).toBe(false);
  });

  it('Escape and the backdrop cancel', () => {
    const escape = mount();
    fireEvent.keyDown(escape.cancel, { key: 'Escape' });
    expect(escape.onCancel).toHaveBeenCalledTimes(1);
    document.body.innerHTML = '';
    const { onCancel } = mount();
    const backdrop = document.querySelector('.confirm-backdrop') as Element;
    const press = (from: Element, to: Element) => {
      fireEvent.mouseDown(from);
      fireEvent.mouseUp(to);
      fireEvent.click(backdrop);
    };
    // One that begins or ends in the question isn't on the backdrop.
    const question = document.querySelector('.confirm-close') as Element;
    press(question, backdrop);
    press(backdrop, question);
    expect(onCancel).not.toHaveBeenCalled();
    press(backdrop, backdrop);
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it('Tab moves between the two buttons', () => {
    const { end, cancel } = mount();
    expect(document.activeElement).toBe(cancel);
    fireEvent.keyDown(cancel, { key: 'Tab' });
    expect(document.activeElement).toBe(end);
    fireEvent.keyDown(end, { key: 'Tab' });
    expect(document.activeElement).toBe(cancel);
  });
});
