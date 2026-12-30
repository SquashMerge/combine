/** An open menu or list of a select over a web page's tile: the page's own view goes under Combine's. */
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { type ReactElement, useRef, useState } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Menu, MenuItem } from '../../src/controls/Menu';
import { Select } from '../../src/controls/Select';
import { WebPages } from '../../src/panels/webPages';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';
import { chooseIn, openList } from '../support/select';
import { HOST_A } from '../support/snapshots';

let port: MemoryWebPagePort;
let pages: WebPages;
let place: DOMRect;
const PAGE = new DOMRect(100, 100, 200, 200);
const OVER = new DOMRect(200, 150, 150, 80);
const BESIDE = new DOMRect(320, 150, 150, 80);

const under = (): unknown => {
  const last = port.last('place');
  return last !== undefined && 'place' in last ? last.place.under : undefined;
};
const settle = () => act(async () => {});

beforeEach(async () => {
  // jsdom lays nothing out, so this says where the page is, and where what is open is.
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this.className === 'hole') return PAGE;
    return this.matches('.popup-place, .popup') && this.closest('[hidden]') === null ? place : new DOMRect(0, 0, 0, 0);
  });
  place = OVER;
  port = new MemoryWebPagePort();
  pages = new WebPages(port);
  await settle();
  const hole = document.body.appendChild(document.createElement('div'));
  hole.className = 'hole';
  const page = { hostId: HOST_A, space: '/work', panel: 'a' };
  pages.attach(page, { hole, onPress: () => undefined, onLeave: () => undefined });
  port.say('a', { type: 'loaded', version: 'v1' });
});
afterEach(() => {
  cleanup();
  pages.dispose();
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

function WithMenu() {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button ref={button} type="button" onClick={() => setOpen(!open)}>Add</button>
      <Menu open={open} onClose={() => setOpen(false)} button={button} label="Add"><MenuItem onPick={() => setOpen(false)}>Shell</MenuItem></Menu>
    </>
  );
}
const field = () => screen.getByRole('combobox');
const CONTROLS: [string, ReactElement, () => void, () => void][] = [
  ['menu', <WithMenu />, () => fireEvent.click(screen.getByRole('button', { name: 'Add' })), () => fireEvent.click(screen.getByRole('menuitem'))],
  ['select', <Select aria-label="Theme" value="ink" options={[{ value: 'ink', label: 'Ink' }]} onChange={() => undefined} />,
    () => void openList(field()), () => chooseIn(field(), 'ink')],
];

it.each(CONTROLS)('puts the page under a %s that is over it, and back once that is closed', async (_, control, open, pick) => {
  render(control);
  await settle();
  expect(under()).toBe(false);
  open();
  await settle();
  expect(under()).toBe(true);
  pick();
  await settle();
  expect(under()).toBe(false);
});

it.each(CONTROLS)('leaves the page above for a %s beside it, until that moves over it', async (_, control, open) => {
  place = BESIDE;
  render(control);
  open();
  await settle();
  expect(under()).toBe(false);
  place = OVER;
  document.querySelector<HTMLElement>('.popup-place')!.style.transform = 'translate(1px, 1px)';
  await settle();
  expect(under()).toBe(true);
});
