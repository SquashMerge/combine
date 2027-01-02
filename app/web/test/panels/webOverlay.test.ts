/** What lies over a web page's tile (#458): while anything does, the page is below, seen through a hole. */
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { OVERLAYS, canvasClip, cutHoles, cutThrough, isCrossed } from '../../src/panels/webCover';
import { WebPages } from '../../src/panels/webPages';
import { cssFiles, filesUnder, parseRules, read, srcRoot } from '../support/css';
import { HOST_A } from '../support/snapshots';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';

const PAGE = { hostId: HOST_A, space: '/work', panel: 'a' };
let port: MemoryWebPagePort;
let pages: WebPages;
let hole: HTMLElement;

function box(left: number, top: number, width: number, height: number, attributes: Record<string, string> = {}): HTMLElement {
  const node = document.createElement('div');
  node.getBoundingClientRect = () => new DOMRect(left, top, width, height);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  return node;
}
const settle = async (): Promise<void> => { for (let i = 0; i < 4; i += 1) await Promise.resolve(); };
const under = (): unknown => {
  const last = port.last('place');
  return last !== undefined && 'place' in last ? last.place.under : undefined;
};

beforeEach(async () => {
  port = new MemoryWebPagePort();
  pages = new WebPages(port);
  await settle();
  hole = box(100, 100, 200, 200);
  document.body.append(hole);
  pages.attach(PAGE, { hole, onPress: () => undefined, onLeave: () => undefined });
  port.say('a', { type: 'loaded', version: 'v1' });
});

afterEach(() => {
  pages.dispose();
  document.body.replaceChildren();
});

it('cuts the hole of a test through all that lies under its window, and no two holes that meet', () => {
  const [shell, over] = [box(0, 0, 800, 600, { class: 'shell' }), box(300, 200, 300, 300, { class: 'test-window' })];
  const [nav, layout, ground, palette] = [document.createElement('nav'), box(200, 0, 600, 600, { class: 'layout' }),
    box(300, 200, 300, 300, { class: 'test-ground' }), box(0, 0, 800, 600, { class: 'palette-backdrop' })];
  nav.getBoundingClientRect = () => new DOMRect(0, 0, 200, 600);
  over.append(ground);
  shell.append(nav, layout, palette, over);
  document.body.append(shell);
  /** As the style gives it back. */
  const outline = (holes: Parameters<typeof canvasClip>[0]) => Object.assign(document.createElement('div').style, { clipPath: canvasClip(holes) }).clipPath;
  const canvas = () => document.querySelector<HTMLElement>('.web-canvas')!.style.clipPath;
  const test = { left: 350, top: 250, right: 550, bottom: 400 };
  const page = { left: 300, top: 300, right: 400, bottom: 500 };
  cutHoles([page]);
  const alone = canvas();
  cutThrough(test, []);
  // A point in both is in one of the parts only.
  expect(canvas()).toBe(outline([test, { ...page, top: 400 }, { ...page, bottom: 400, right: 350 }]));
  expect(layout.style.clipPath).toBe(outline([{ left: 150, top: 250, right: 350, bottom: 400 }]));
  expect(ground.style.clipPath).toBe(outline([{ left: 50, top: 50, right: 250, bottom: 200 }]));
  expect([nav, palette, over].map((element) => element.style.clipPath)).toEqual(['', '', '']);
  cutThrough(null, []);
  expect([canvas(), layout.style.clipPath, ground.style.clipPath]).toEqual([alone, '', '']);
  cutThrough(test, []);
  cutHoles([]);
  expect([canvas(), document.documentElement.hasAttribute('data-web-hole')]).toEqual([outline([test]), true]);
  cutThrough(null, []);
  expect([canvas(), document.documentElement.hasAttribute('data-web-hole')]).toEqual(['', false]);

  // The rail too, when the window lies on it.
  const onRail = { left: 150, top: 250, right: 350, bottom: 400 };
  cutThrough(onRail, []);
  expect(nav.style.clipPath).toBe(outline([onRail]));
  expect(layout.style.clipPath).toBe(outline([{ left: -50, top: 250, right: 150, bottom: 400 }]));
  // Where the test may be a page has no hole, also when the test has none.
  cutThrough(null, [test, onRail]);
  cutHoles([page]);
  expect([canvas(), nav.style.clipPath]).toEqual([outline([{ ...page, bottom: 400, top: 400 }, { ...page, top: 400 }].slice(1)), '']);
  cutHoles([]);
  cutThrough(null, []);
});

it('comes back only after the last of two overlays', async () => {
  expect(under()).toBe(false);
  const [menu, dialog] = [box(150, 150, 50, 50, { role: 'menu' }), box(0, 0, 400, 400, { role: 'dialog' })];
  document.body.append(menu);
  await settle();
  expect(under()).toBe(true);
  document.body.append(dialog);
  await settle();
  menu.remove();
  await settle();
  expect(under()).toBe(true);
  dialog.remove();
  await settle();
  expect(under()).toBe(false);
});

it('follows an overlay that moves, and is not asked by a terminal that draws', async () => {
  const tooltip = box(300, 100, 50, 50, { role: 'menu' });
  const terminal = box(0, 0, 90, 90, { class: 'terminal-view' });
  document.body.append(tooltip, terminal);
  await settle();
  expect(under()).toBe(false);
  let asked = 0;
  hole.getBoundingClientRect = () => { asked += 1; return new DOMRect(100, 100, 200, 200); };
  terminal.append(document.createElement('div'));
  terminal.style.top = '1px';
  await settle();
  expect(asked).toBe(0);
  tooltip.getBoundingClientRect = () => new DOMRect(200, 100, 50, 50);
  tooltip.style.left = '200px';
  await settle();
  expect(under()).toBe(true);
});

it('goes below for one that is moved by its class alone', async () => {
  const menu = box(300, 100, 50, 50, { role: 'menu' });
  document.body.append(menu);
  await settle();
  expect(under()).toBe(false);
  menu.getBoundingClientRect = () => new DOMRect(200, 100, 50, 50);
  menu.className = 'moved';
  await settle();
  expect(under()).toBe(true);
});

it('watches the document only while a page may be seen', async () => {
  const [watch, stop] = [vi.spyOn(MutationObserver.prototype, 'observe'), vi.spyOn(MutationObserver.prototype, 'disconnect')];
  pages.stop(PAGE);
  expect(stop).toHaveBeenCalledTimes(1);
  // Its tile stays, and nothing of it can be seen: stopped, waiting, or with a card.
  pages.load(PAGE);
  for (const event of [{ type: 'waiting' }, { type: 'not_allowed' }, { type: 'loading', version: 'v1' }] as const) port.say('a', event);
  expect(watch).not.toHaveBeenCalled();
  port.say('a', { type: 'loaded', version: 'v1' });
  expect(watch).toHaveBeenCalledTimes(1);
  // What came over it in the meantime counts at once.
  port.say('a', { type: 'crashed' });
  document.body.append(box(200, 100, 50, 50, { role: 'menu' }));
  port.say('a', { type: 'loaded', version: 'v1' });
  expect(under()).toBe(true);
  expect(watch).toHaveBeenCalledTimes(2);
  vi.restoreAllMocks();
});

it('goes below for the popup of a Tracker item, wherever that is moved to', async () => {
  const popup = box(500, 500, 50, 50);
  popup.className = 'tracker-popup';
  document.body.append(popup);
  await settle();
  expect(under()).toBe(false);
  popup.getBoundingClientRect = () => new DOMRect(200, 100, 50, 50);
  popup.style.left = '200px';
  await settle();
  expect(under()).toBe(true);
});

it('is below for as long as the popup of a Tracker item is open, since its backdrop is over the window', async () => {
  const backdrop = box(0, 0, 800, 600, { class: 'confirm-backdrop detail-modal-backdrop' });
  backdrop.append(box(500, 500, 50, 50, { class: 'detail-modal tracker-popup', role: 'dialog' }));
  document.body.append(backdrop);
  await settle();
  expect(under()).toBe(true);
  backdrop.remove();
  await settle();
  expect(under()).toBe(false);
});

it('stays above for one that is beside it', async () => {
  document.body.append(box(300, 100, 50, 50, { role: 'menu' }));
  await settle();
  expect(under()).toBe(false);
});

it('stays below through a drag, a reload and a hidden tab while something is over it', async () => {
  const divider = box(0, 0, 5, 5);
  document.body.append(divider);
  divider.setAttribute('data-dragging', 'true');
  await settle();
  expect(under()).toBe(true);
  pages.reload(PAGE);
  port.say('a', { type: 'loading', version: 'v1' });
  port.say('a', { type: 'loaded', version: 'v1' });
  expect(under()).toBe(true);
  const dialog = box(0, 0, 400, 400, { role: 'alertdialog' });
  document.body.append(dialog);
  divider.removeAttribute('data-dragging');
  await settle();
  expect(under()).toBe(true);
  hole.remove();
  await settle();
  expect(port.last('show')).toMatchObject({ visible: false });
  document.body.append(hole);
  await settle();
  expect(port.last('show')).toMatchObject({ visible: true });
  expect(under()).toBe(true);
  dialog.remove();
  await settle();
  expect(under()).toBe(false);
});

it('cuts a hole only for a page that is drawn', async () => {
  const canvas = document.querySelector<HTMLElement>('.web-canvas')!;
  expect(document.documentElement.hasAttribute('data-web-hole')).toBe(true);
  expect(canvasClip([{ left: 100, top: 100, right: 300, bottom: 300 }])).toBe(
    'polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, 100px 100px, 300px 100px, 300px 300px, 100px 300px, 100px 100px, 0 0)',
  );
  port.say('a', { type: 'crashed' });
  expect(document.documentElement.hasAttribute('data-web-hole')).toBe(false);
  expect(canvas.style.clipPath).toBe('');
});

it.each(['layout', 'rail'])('sees a menu within the %s that lies over the window of a test', (where) => {
  const shell = box(0, 0, 800, 600, { class: 'shell' });
  const within = document.createElement(where === 'rail' ? 'nav' : 'div');
  if (where === 'layout') within.className = 'layout';
  const menu = box(100, 100, 50, 50, { role: 'menu' });
  within.append(menu);
  shell.append(within);
  document.body.append(shell);
  expect(isCrossed({ left: 140, top: 140, right: 300, bottom: 300 })).toBe(true);
  expect(isCrossed({ left: 160, top: 140, right: 300, bottom: 300 })).toBe(false);
  // One over that window is none of its.
  document.body.append(menu);
  expect(isCrossed({ left: 140, top: 140, right: 300, bottom: 300 })).toBe(false);
});

it('knows every fixed layer and every popup of the app', () => {
  // A layer drawn over the window, or over more than its own panel, is fixed or has one of these roles.
  const known = new Set<string>(OVERLAYS);
  // The canvas is the ground; the preview is only drawn within a drag; the detail sheet and the pickers are dialogs.
  const exempt = new Set(['.web-canvas', '.tile-drop-preview']);
  const fixed = cssFiles().flatMap((path) => parseRules(read(path)))
    .filter((rule) => rule.declarations['position'] === 'fixed')
    .flatMap((rule) => rule.selector.split(',').map((part) => part.trim()));
  // A selector that ends in a known one, such as a menu's role, picks out some of its elements.
  const listed = (selector: string) => [...known].some((one) => selector.endsWith(one));
  expect(fixed.filter((selector) => !listed(selector) && !exempt.has(selector))).toEqual([]);
  const roles = new Set(filesUnder(srcRoot, ['.tsx']).flatMap((path) =>
    [...read(path).matchAll(/aria-modal|role="(dialog|alertdialog|menu|listbox)"/g)].flatMap((found) => found[1] ?? [])));
  expect([...roles].filter((role) => !known.has(`[role="${role}"]`))).toEqual([]);
});

it('counts the edge of a menu in the height it is given, so that it fits a very low window', () => {
  const rules = cssFiles().flatMap((path) => parseRules(read(path))).filter(({ selector }) => selector === '.popup');
  expect(rules.map(({ declarations }) => declarations['box-sizing'])).toEqual(['border-box']);
});
