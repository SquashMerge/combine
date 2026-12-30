import { beforeAll, describe, expect, it } from 'vitest';
import { contrastRatio, opaqueOver, type Rgba } from '../src/model/colour';
import { lookVariables, resolveLook } from '../src/model/look';
import { PRESET_NAMES } from '../src/model/theme';
import { cssFiles, read, stripComments } from './support/css';

/** What is chosen or filled, as the app draws it. The pointer is on the element with `data-hover`. */
const CHOSEN: Record<string, string> = {
  'the selected space': `<div class="shell"><nav aria-label="Spaces"><ul><li><div class="space-row" data-hover>
    <button data-hover class="space-button" aria-current="true"><span class="space-name">bakery</span><span class="read-only">read-only</span></button></div></li></ul></nav></div>`,
  'the active terminal': `<div class="shell"><nav aria-label="Spaces"><ul class="space-terminals"><li aria-current="true" data-hover>
    <button data-hover class="terminal-entry"><span class="name">claude</span><span class="command">claude</span><span class="state">running</span></button></li></ul></nav></div>`,
  'All spaces, pressed': '<div class="shell"><nav><div class="rail-header"><button data-hover aria-pressed="true">All spaces</button></div></nav></div>',
  'Add terminal': '<div class="shell"><nav><button data-hover class="button-primary">+</button></nav></div>',
  'the shown layout tab': '<div class="layout"><div class="layout-tab-wrap" data-hover><button data-hover role="tab" class="layout-tab" aria-selected="true">Tab 1</button></div></div>',
  'the shown tab of a tile': '<div class="tile"><div class="tile-bar"><button data-hover role="tab" aria-selected="true">Orders</button></div></div>',
  'a pressed button of a tile': '<div class="tile"><div class="tile-actions"><button data-hover aria-pressed="true">+</button></div></div>',
  'the shown web page': '<div class="tile"><div class="web-strip"><button data-hover role="tab" aria-selected="true">Board</button></div></div>',
  'the shown tab of a detail': '<div class="detail-modal"><div class="detail-modal-tabs"><button data-hover role="tab" aria-selected="true">Checks</button></div></div>',
  'the scope of the tracker': '<div class="tile"><div class="tracker-scope"><button data-hover aria-pressed="true">Open</button></div></div>',
  'the chosen command': '<div class="palette"><ul><li data-hover aria-selected="true">Orders<span class="detail">bakery</span></li></ul></div>',
  'the chosen file': '<div class="palette"><ul class="file-picker-list"><li data-hover aria-selected="true">README.md</li></ul></div>',
  'the chosen option': '<div class="popup"><div data-hover data-highlighted class="popup-item" role="option" aria-selected="true">Paper</div></div>',
  'the chosen worktree': '<div class="popup"><div data-hover data-active class="worktree-row" role="option" aria-selected="true">main<span class="worktree-line">src</span></div></div>',
  'the file in view': '<div class="tile"><div data-hover class="combine-view__diff-tree-row" aria-current="true"><span>loader.ts</span></div></div>',
  'a pressed tool of a diff': '<div class="tile"><button data-hover class="combine-view__diff-tool" aria-pressed="true">Files</button></div>',
  'the selected record': '<div class="tile"><div class="combine-view__table"><div data-hover class="records-row" aria-selected="true">412</div></div></div>',
};

const rgba = (text: string): Rgba => {
  const [r = 0, g = 0, b = 0, alpha = 1] = (/^rgba?\((.*)\)$/.exec(text)?.[1] ?? '').split(',').map(Number);
  return { r, g, b, a: Math.round(alpha * 255) };
};

function textOver(element: Element): { text: string; ratio: number } {
  const layers: Rgba[] = [];
  for (let at: Element | null = element; at !== null; at = at.parentElement) {
    layers.push(rgba(getComputedStyle(at).backgroundColor));
    if (layers.at(-1)!.a === 255) break;
  }
  const behind = layers.reverse().reduce((under, layer) => opaqueOver(layer, under));
  return { text: element.textContent, ratio: contrastRatio(rgba(getComputedStyle(element).color), behind) };
}

describe.each(PRESET_NAMES)('under the pointer in %s', (theme) => {
  beforeAll(() => {
    // The app's own rules and their weights, with an attribute for the pointer, which jsdom doesn't have.
    const style = document.createElement('style');
    const first = (path: string): number => (/(tokens|shell)\.css$/.test(path) ? 0 : 1);
    style.textContent = cssFiles().sort((a, b) => first(a) - first(b)).map((path) => stripComments(read(path)).replaceAll(':hover', '[data-hover]')).join('\n');
    document.head.append(style);
    const look = resolveLook({ settings: { version: 1, theme }, herdr: null, systemDark: theme !== 'paper', isFontAvailable: () => false });
    for (const [name, value] of Object.entries(lookVariables(look))) document.documentElement.style.setProperty(name, value);
    return () => {
      style.remove();
      document.documentElement.removeAttribute('style');
    };
  });

  it.each(Object.entries(CHOSEN))('%s can be read', (_name, html) => {
    document.body.innerHTML = html;
    const chosen = [...document.querySelectorAll('[data-hover]')].at(-1)!;
    for (const each of [chosen, ...chosen.children]) {
      const { text, ratio } = textOver(each);
      expect(ratio, text).toBeGreaterThanOrEqual(4.5);
    }
  });
});
