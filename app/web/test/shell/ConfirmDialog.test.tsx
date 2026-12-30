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

  it('leaves an alert that comes later to be heard', () => {
    const { rerender } = render(<Page first />);
    rerender(<Page first alert />);
    expect(screen.getByRole('alert').textContent).toBe('Something failed');
  });
});
