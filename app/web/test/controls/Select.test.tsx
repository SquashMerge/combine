import { fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { expect, it, vi } from 'vitest';
import { Select } from '../../src/controls/Select';
import { choicesOf, chooseIn, openList } from '../support/select';

const OPTIONS = [{ value: 'graphite', label: 'Graphite' }, { value: 'ink', label: 'Ink' }, { value: 'paper', label: 'Paper', disabled: true }];

function Form({ onChange = () => undefined, readOnly = false, disabled = false, start = 'graphite' }: {
  onChange?: (value: string) => void; readOnly?: boolean; disabled?: boolean; start?: string;
}) {
  const [value, setValue] = useState(start);
  return (
    <div onKeyDown={(event) => { if (event.key === 'Escape') onChange('the dialog closes'); }}>
      <label htmlFor="theme">Theme</label>
      <Select id="theme" value={value} options={OPTIONS} placeholder="None" readOnly={readOnly} disabled={disabled}
        onChange={(next) => { onChange(next); setValue(next); }} />
    </div>
  );
}
const field = () => screen.getByRole('combobox', { name: 'Theme' });

it('says its choice, opens on it, and gives the focus back with the new one', () => {
  const onChange = vi.fn();
  render(<Form onChange={onChange} />);
  expect(field().textContent).toBe('Graphite');
  field().focus();
  expect(openList(field()).contains(document.activeElement)).toBe(true);
  expect(document.activeElement?.textContent).toBe('Graphite');
  chooseIn(field(), 'ink');
  expect(onChange.mock.calls).toEqual([['ink']]);
  expect(field().textContent).toBe('Ink');
  expect(document.activeElement).toBe(field());
  expect(field().getAttribute('aria-expanded')).toBe('false');
});

it('gives the focus back before the choice acts, so that it can send it on', () => {
  render(<><input aria-label="Next" /><Form onChange={() => screen.getByRole('textbox', { name: 'Next' }).focus()} /></>);
  field().focus();
  chooseIn(field(), 'ink');
  expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Next' }));
});

it('closes with Escape, and only itself', () => {
  const onChange = vi.fn();
  render(<Form onChange={onChange} />);
  field().focus();
  openList(field());
  fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
  expect(field().getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(field());
  expect(onChange).not.toHaveBeenCalled();
});

it('says nothing for the choice it has, and takes none that is disabled', () => {
  const onChange = vi.fn();
  render(<Form onChange={onChange} />);
  expect(choicesOf(field()).map((choice) => choice.textContent)).toEqual(['Graphite', 'Ink', 'Paper']);
  chooseIn(field(), 'graphite');
  chooseIn(field(), 'paper');
  expect(onChange).not.toHaveBeenCalled();
});

it('shows its placeholder for a value no choice has', () => {
  render(<Form start="gone" />);
  expect(field().textContent).toBe('None');
});

it.each(['readOnly', 'disabled'] as const)('stays closed while it is %s, and says so', (state) => {
  render(<Form {...{ [state]: true }} />);
  fireEvent.keyDown(field(), { key: 'ArrowDown' });
  expect(field().getAttribute('aria-disabled')).toBe('true');
  expect(field().getAttribute('aria-expanded')).toBe('false');
  // It can still be reached and read.
  expect(field().hasAttribute('disabled')).toBe(state === 'disabled');
});
