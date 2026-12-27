import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { ConfirmClosePanel } from '../../src/shell/ConfirmClosePanel';
import { LINUX_PLATFORM, setPlatform } from '../support/platform';

function mount(lifetime: 'persistent' | 'scratch' = 'persistent', keyHeld = true) {
  const onConfirm = vi.fn();
  const onCancel = vi.fn();
  render(
    <ConfirmClosePanel
      label="notes"
      lifetime={lifetime}
      keyHeld={keyHeld}
      onConfirm={onConfirm}
      onCancel={onCancel}
    />,
  );
  return { onConfirm, onCancel, close: screen.getByRole('button', { name: lifetime === 'persistent' ? 'Close' : 'Close and delete' }), cancel: screen.getByRole('button', { name: 'Cancel' }) };
}

describe('ConfirmClosePanel', () => {
  const question = (lifetime: 'persistent' | 'scratch', unfinished: number) => {
    const view = render(
      <ConfirmClosePanel label="notes" lifetime={lifetime} unfinished={unfinished} onConfirm={vi.fn()} onCancel={vi.fn()} />,
    );
    const text = screen.getByRole('alertdialog').textContent ?? '';
    view.unmount();
    return text;
  };

  it('names the unfinished requests a scratch close drops, and only then', () => {
    expect(question('scratch', 0)).not.toContain('request');
    expect(question('scratch', 2)).toContain('keep it in the project. It also drops 2 unfinished requests.');
    expect(question('scratch', 1)).toContain('It also drops 1 unfinished request.');
    expect(question('persistent', 2)).toBe(question('persistent', 0));
  });

  it('Cancel has the focus first', () => {
    const { cancel } = mount();
    expect(document.activeElement).toBe(cancel);
  });

  it('a held Enter neither confirms nor cancels', () => {
    const { cancel, close, onConfirm, onCancel } = mount();
    // The key that ran the palette entry is still down: it repeats, and the browser turns it
    // into clicks with no pointer behind them.
    expect(fireEvent.keyDown(cancel, { key: 'Enter', repeat: true })).toBe(false);
    expect(fireEvent.keyDown(close, { key: ' ', repeat: true })).toBe(false);
    fireEvent.click(cancel, { detail: 0 });
    fireEvent.click(close, { detail: 0 });
    expect(onCancel).not.toHaveBeenCalled();
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it('after Enter is released, Enter on Close confirms once', () => {
    const { close, onConfirm } = mount();
    fireEvent.keyUp(document.body, { key: 'Enter' });
    close.focus();
    fireEvent.keyDown(close, { key: 'Enter' });
    fireEvent.click(close, { detail: 0 });
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it('a fresh Enter press ends the hold, and a modifier released does not', () => {
    const { close, onConfirm } = mount();
    fireEvent.keyUp(document.body, { key: 'Meta' });
    fireEvent.keyDown(document.body, { key: 'Enter', repeat: true });
    fireEvent.click(close, { detail: 0 });
    expect(onConfirm).not.toHaveBeenCalled();
    fireEvent.keyDown(document.body, { key: 'Enter' });
    fireEvent.click(close, { detail: 0 });
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it('a question opened with no key held takes a click with no pointer at once', () => {
    // Opened by the pointer: there is no key to wait for, so a click-only activation (detail 0,
    // with no key events) answers.
    const cancelled = mount('persistent', false);
    fireEvent.click(cancelled.cancel, { detail: 0 });
    expect(cancelled.onCancel).toHaveBeenCalledTimes(1);
  });

  it('a question opened with no key held confirms on a click with no pointer', () => {
    const { close, onConfirm } = mount('scratch', false);
    fireEvent.click(close, { detail: 0 });
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it('a question opened with no key held still refuses an auto-repeated key', () => {
    const { cancel } = mount('persistent', false);
    expect(fireEvent.keyDown(cancel, { key: 'Enter', repeat: true })).toBe(false);
  });

  it('a mouse click confirms at once', () => {
    const { close, cancel, onConfirm, onCancel } = mount();
    fireEvent.click(close, { detail: 1 });
    fireEvent.click(cancel, { detail: 1 });
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it('the persistent wording keeps the files and is not dangerous', () => {
    const { close } = mount('persistent');
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('Close panel?');
    expect(dialog.textContent).toContain(
      'Closing notes takes it off the screen. Its files stay in the project, and you can reopen it from ⌘K.',
    );
    expect(close.className).not.toContain('button-danger');
  });

  it('the persistent wording names Ctrl+K off macOS', () => {
    setPlatform(LINUX_PLATFORM);
    mount('persistent');
    expect(screen.getByRole('alertdialog').textContent).toContain(
      'Closing notes takes it off the screen. Its files stay in the project, and you can reopen it from Ctrl+K.',
    );
  });

  it('the scratch wording deletes and is dangerous', () => {
    const { close } = mount('scratch');
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('Close scratch panel?');
    expect(dialog.textContent).toContain(
      "Closing notes deletes its content, and it can't be restored. Pin it first to keep it in the project.",
    );
    expect(close.className).toContain('button-danger');
  });
});

describe('comments not sent', () => {
  it('30: a scratch close counts the drafts it drops, with the unfinished requests or alone', () => {
    const question = (lifetime: 'persistent' | 'scratch', unfinished: number, drafts: number) => {
      const view = render(
        <ConfirmClosePanel label="notes" lifetime={lifetime} unfinished={unfinished} drafts={drafts}
          onConfirm={vi.fn()} onCancel={vi.fn()} />,
      );
      const text = screen.getByRole('alertdialog').textContent ?? '';
      view.unmount();
      return text;
    };
    expect(question('scratch', 0, 3)).toContain("It also drops 3 comments you haven't sent.");
    expect(question('scratch', 1, 1)).toContain("It also drops 1 unfinished request and 1 comment you haven't sent.");
    expect(question('persistent', 0, 3)).toBe(question('persistent', 0, 0));
  });
});
