import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { ConfirmDialog } from '../../src/shell/ConfirmDialog';

afterEach(cleanup);

const question = (title: string) => (
  <ConfirmDialog title={title} text="Really?" confirmLabel={`Yes, ${title}`} onConfirm={() => undefined} onCancel={() => undefined} />
);

function Page({ first = false, second = false, alert = false }) {
  return (
    <div>
      <nav><button type="button">In the rail</button></nav>
      <main>
        <button type="button">In a tile</button>
        <span aria-hidden="true" data-testid="glyph">×</span>
        {first && question('one')}
        {second && question('two')}
      </main>
      {alert && <p role="alert">Something failed</p>}
    </div>
  );
}

const heard = () => screen.queryAllByRole('button').map((button) => button.textContent);

describe('a question over the app', () => {
  it('hides what is behind it from assistive technology, and gives it back', () => {
    const { rerender } = render(<Page />);
    expect(heard()).toEqual(['In the rail', 'In a tile']);
    rerender(<Page first />);
    expect(heard()).toEqual(['Cancel', 'Yes, one']);
    rerender(<Page />);
    expect(heard()).toEqual(['In the rail', 'In a tile']);
    // What was hidden before stays so.
    expect(screen.getByTestId('glyph').getAttribute('aria-hidden')).toBe('true');
  });

  it('holds with a second question, whichever closes first', () => {
    for (const left of [{ first: true }, { second: true }]) {
      const { rerender, unmount } = render(<Page first />);
      rerender(<Page first second />);
      expect(heard()).toEqual(['Cancel', 'Yes, two']);
      rerender(<Page {...left} />);
      expect(heard()).not.toContain('In a tile');
      rerender(<Page />);
      expect(heard()).toEqual(['In the rail', 'In a tile']);
      unmount();
    }
  });

  it('keeps the focus and the way back in one order when two are open', () => {
    const cancelOf = (title: string) => screen.getByRole('alertdialog', { name: title }).querySelector('button');
    for (const together of [true, false]) {
      for (const left of [{ first: true }, { second: true }]) {
        const { rerender, unmount } = render(<Page />);
        const opener = screen.getByRole('button', { name: 'In a tile' });
        opener.focus();
        if (!together) rerender(<Page first />);
        rerender(<Page first second />);
        // The top one alone is there, and has the focus.
        expect(screen.getAllByRole('alertdialog')).toHaveLength(1);
        expect(document.activeElement).toBe(cancelOf('two'));
        rerender(<Page {...left} />);
        expect(document.activeElement).toBe(cancelOf(left.first ? 'one' : 'two'));
        rerender(<Page />);
        expect(document.activeElement).toBe(opener);
        expect(heard()).toEqual(['In the rail', 'In a tile']);
        unmount();
      }
    }
  });

  it('keeps a question over the whole page on top of one that opens later', () => {
    const over = { from: null };
    const Both = ({ later }: { later: boolean }) => (
      <div>
        {later && question('later')}
        <ConfirmDialog title="over" text="Really?" confirmLabel="Yes" over={over} onConfirm={() => undefined} onCancel={() => undefined} />
      </div>
    );
    const { rerender } = render(<Both later={false} />);
    const focused = document.activeElement;
    rerender(<Both later />);
    expect(screen.getAllByRole('alertdialog').map((dialog) => dialog.querySelector('h2')?.textContent)).toEqual(['over']);
    expect(document.activeElement).toBe(focused);
  });

  it('hides only what is there as it opens, not an alert put beside it later', () => {
    const { rerender } = render(<Page first />);
    rerender(<Page first alert />);
    expect(screen.getByRole('alert').textContent).toBe('Something failed');
  });
});
