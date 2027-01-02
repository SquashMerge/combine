/** The scripts that write for an agent (app/src-tauri/src/pages/steps), in a page that changes its fields meanwhile. */
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const STEPS = resolve(import.meta.dirname, '../../src-tauri/src/pages/steps');
const script = (argument: string, file: string) =>
  new Function(argument, ['walk.js', file].map((name) => readFileSync(resolve(STEPS, name), 'utf8')).join('')) as (given: string) => string;
const [page, write] = [script('call', 'page.js'), script('text', 'write.js')];
const does = (what: string, args = {}) => JSON.parse(page(JSON.stringify({ what, ...args }))) as { ok?: { yes?: boolean }; error?: string };
const field = (name: string) => document.querySelector<HTMLInputElement>(`[name=${name}]`)!;

let active = 0;

beforeEach(() => {
  active = 0;
  vi.stubGlobal('MutationObserver', class extends MutationObserver {
    override observe(...given: Parameters<MutationObserver['observe']>) { active += 1; super.observe(...given); }
    override disconnect() { active -= 1; super.disconnect(); }
  });
  document.body.innerHTML = '<input name="plain"><input name="secret" type="password"><input name="fixed" type="date" readonly><input name="day" type="date">';
  // What jsdom doesn't have: nothing is laid out there, and it has no editing commands.
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 50, 20));
  Object.assign(Element.prototype, { checkVisibility: () => true });
  Object.assign(Document.prototype, {
    queryCommandEnabled: () => true,
    execCommand(_: string, __: boolean, text: string) {
      const at = document.activeElement as HTMLInputElement;
      if (!at.dispatchEvent(new InputEvent('beforeinput', { bubbles: true, cancelable: true, data: text }))) return;
      const to = document.activeElement as HTMLInputElement;
      to.value += text;
      to.dispatchEvent(new InputEvent('input', { bubbles: true, data: text }));
    },
  });
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  document.body.innerHTML = '';
});

/** Types as an agent's step does, and says what came of it and whether the text stays covered. */
function types(name = 'plain') {
  field(name).focus();
  expect(does('writable', { clear: false, press: null }).error).toBeUndefined();
  return [write('hunter2'), does('covers').ok?.yes];
}

it('tells a text that went into an ordinary field, and none in one for a password', () => {
  expect(types()).toEqual(['took', false]);
  expect(types('secret')).toEqual(['took', true]);
  expect(active).toBe(0);
});

it.each<[string, string, (at: HTMLInputElement) => void]>([
  ['makes it one for a password', 'took', (at) => { at.type = 'password'; }],
  ['makes it one for a moment', 'took', (at) => { at.type = 'password'; at.type = 'text'; }],
])('covers a text when the page %s', (_, says, doing) => {
  field('plain').addEventListener('input', () => doing(field('plain')));
  expect(types()).toEqual([says, true]);
  expect(active).toBe(0);
});

it('covers a text in a field that was for a password as the cursor came', () => {
  field('secret').focus();
  does('writable', { clear: false, press: null });
  field('secret').type = 'text';
  expect([write('hunter2'), does('covers').ok?.yes]).toEqual(['took', true]);
});

it('covers a text that the page puts in another field, and one after which the cursor is in another', () => {
  field('plain').addEventListener('beforeinput', (event) => {
    event.preventDefault();
    field('secret').value = (event as InputEvent).data!;
  }, { once: true });
  expect(types()).toEqual(['itself', true]);
  field('plain').addEventListener('beforeinput', () => field('secret').focus(), { once: true });
  expect(types()[1]).toBe(true);
  field('plain').addEventListener('input', () => field('secret').focus(), { once: true });
  expect(types()).toEqual(['took', true]);
  expect(types()).toEqual(['took', false]);
});

it('covers a text that the page puts in another field while this one shows only dots', () => {
  field('plain').addEventListener('beforeinput', (event) => {
    event.preventDefault();
    field('secret').value = (event as InputEvent).data!;
    field('plain').value = '•'.repeat(7);
  });
  expect(types()).toEqual(['took', true]);
});

it('leaves nothing behind in the page, however a step ends', () => {
  // In the shown page nobody asks what may be told.
  for (let n = 0; n < 3; n += 1) { field('plain').focus(); does('writable', { clear: false, press: null }); write('a'); }
  expect(active).toBe(0);
  // Given up before the write.
  does('writable', { clear: false, press: null });
  // The document or the field went, or the cursor did.
  field('day').focus();
  expect(write('a')).toBe('moved');
  // Refused, too late, and done.
  const until = Date.now() + 9_999;
  expect(does('choose', { text: 'x', value: '2027-01-01', until }).error).toBeDefined();
  for (const [name, by, value] of [['fixed', until, '2027-01-01'], ['day', 1, '2027-01-01'], ['day', until, 'never']] as const) {
    field(name).setAttribute('aria-label', name);
    expect(does('choose', { text: name, value, until: by }).error).toBeDefined();
  }
  expect(does('choose', { text: 'day', value: '2027-01-01', until })).toEqual({ ok: {} });
  expect(does('covers').ok?.yes).toBe(false);
  // A page that fails as it gets the text.
  Object.assign(Document.prototype, { execCommand: () => { throw new Error('gone'); } });
  field('plain').focus();
  does('writable', { clear: false, press: null });
  expect(() => write('a')).toThrow('gone');
  expect(does('covers').ok?.yes).toBe(true);
  expect(active).toBe(0);
});
