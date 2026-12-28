import { expect, it, vi } from 'vitest';
import { tellUse, USED_EVERY_MS } from '../../src/panels/appUsed';

it('tells of a click, a key and the focus, but not of each one', () => {
  let now = 0;
  const tell = vi.fn(async () => {});
  const stop = tellUse(tell, () => now);
  expect(tell).toHaveBeenCalledTimes(0);
  window.dispatchEvent(new Event('pointerdown'));
  now += USED_EVERY_MS - 1;
  window.dispatchEvent(new Event('keydown'));
  expect(tell).toHaveBeenCalledTimes(1);
  now += 1;
  const inner = document.body.appendChild(document.createElement('div'));
  inner.addEventListener('keydown', (event) => event.stopPropagation());
  inner.dispatchEvent(new Event('keydown', { bubbles: true }));
  now += USED_EVERY_MS;
  window.dispatchEvent(new Event('focus'));
  expect(tell).toHaveBeenCalledTimes(3);
  stop();
  now += USED_EVERY_MS;
  window.dispatchEvent(new Event('pointerdown'));
  expect(tell).toHaveBeenCalledTimes(3);
});
