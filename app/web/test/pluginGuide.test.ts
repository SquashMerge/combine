import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, it, vi } from 'vitest';

const guide = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), '../../../docs/plugins.md'), 'utf8');

/** A file of the example, as the guide prints it. */
function printed(path: string): string {
  const found = new RegExp(`^\\\`${path.replaceAll('.', '\\.')}\\\`[^\\n]*\\n\\n\`\`\`\\w*\\n([^]*?)\\n\`\`\``, 'm').exec(guide);
  if (found === null) throw new Error(`the guide has no ${path}`);
  return found[1]!;
}

interface Layer { id: string; name: string }

it("the page of the guide's example keeps the user's place in it", () => {
  document.body.innerHTML = printed('pages/tree/index.html').replace(/<script.*/s, '');
  let selected: { id: string } | null = null;
  const selection = Object.assign(new EventTarget(), {
    get: () => selected,
    set: vi.fn(async (_key: string, value: { id: string }) => {
      selected = value;
      selection.dispatchEvent(new Event('change'));
    }),
  });
  const combine = Object.assign(new EventTarget(), {
    data: { value: null as { layers: Layer[] } | null, at: null, stale: false, error: null },
    selection,
  });
  const give = (...names: string[]): void => {
    combine.data = { ...combine.data, value: { layers: names.map((name) => ({ id: name.toLowerCase(), name })) } };
    combine.dispatchEvent(new Event('data'));
  };
  new Function('combine', printed('pages/tree/app.js'))(combine);
  const buttons = () => [...document.querySelectorAll('button')];
  const names = () => buttons().map((button) => button.textContent);
  expect(names()).toEqual([]);
  give('App', 'Core', 'Storage');
  expect(names()).toEqual(['App', 'Core', 'Storage']);
  const core = buttons()[1]!;
  core.focus();
  core.click();
  expect(selection.set).toHaveBeenCalledExactlyOnceWith('layer', { id: 'core' });
  expect(buttons().map((button) => button.getAttribute('aria-pressed'))).toEqual(['false', 'true', 'false']);
  expect(document.activeElement).toBe(core);
  // Before it one comes and one goes.
  give('First', 'Core', 'Storage', 'Last');
  expect(names()).toEqual(['First', 'Core', 'Storage', 'Last']);
  give('App', 'First', 'Core');
  expect(names()).toEqual(['App', 'First', 'Core']);
  expect(document.activeElement).toBe(core);
});
