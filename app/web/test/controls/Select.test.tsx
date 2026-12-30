import { fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { expect, it, vi } from 'vitest';
import { Select } from '../../src/controls/Select';
import { holds } from '../../src/controls/popupFocus';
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

it.each(['disabled', 'readOnly'] as const)('stays closed after it was %s while open', (how) => {
  const view = render(<><input aria-label="Next" /><Form /></>);
  field().focus();
  openList(field());
  view.rerender(<><input aria-label="Next" /><Form {...{ [how]: true }} /></>);
  expect(field().getAttribute('aria-expanded')).toBe('false');
  screen.getByRole('textbox', { name: 'Next' }).focus();
  view.rerender(<><input aria-label="Next" /><Form /></>);
  expect(field().getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Next' }));
});

it('is in the window of its field, and a press let go on a choice is no press on the window', () => {
  const onWindow = vi.fn();
  render(<div className="some-backdrop" data-testid="window" onClick={onWindow}><section data-testid="box"><Form /></section><input /></div>);
  const list = openList(field());
  const [shown, box] = [screen.getByTestId('window'), screen.getByTestId('box')];
  expect([shown.contains(list), box.contains(list)]).toEqual([true, false]);
  expect([holds(box, document.activeElement), holds(box, screen.getByRole('textbox')), holds(box, null)]).toEqual([true, false, false]);
  // The browser's click after it is of what holds both.
  fireEvent.mouseUp(list.querySelector('[data-value="ink"]')!);
  fireEvent.click(shown);
  expect(onWindow).not.toHaveBeenCalled();
});

it('lets Tab go on from the field', () => {
  render(<Form />);
  field().focus();
  openList(field());
  expect(fireEvent.keyDown(document.activeElement!, { key: 'Tab' })).toBe(true);
  expect(field().getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(field());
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
