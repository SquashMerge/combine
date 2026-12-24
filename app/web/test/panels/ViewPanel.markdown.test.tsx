import { act, cleanup } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { keepMarkdownPlaces } from '../../src/panels/markdownReader';
import { renderSource } from '../../src/renderers/lazy';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { content, flush, HOST, listed, mountPanel } from '../support/viewPanel';

const LINE = 20;
const VIEW = 100;
let scrollTop = 0;

/** Every block is one line high, below a 28 px line for each status or failure. */
beforeEach(() => {
  scrollTop = 0;
  const all = () => [...document.querySelectorAll('.combine-markdown > *')];
  const above = () => document.querySelectorAll('.view-panel > :not(.view-panel-content)').length * 28;
  const clamp = (value: number) => Math.max(0, Math.min(value, above() + all().length * LINE - VIEW));
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) {
    return this.isConnected ? VIEW : 0;
  });
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(() => above() + all().length * LINE);
  vi.spyOn(Element.prototype, 'scrollTop', 'get').mockImplementation(() => (scrollTop = clamp(scrollTop)));
  vi.spyOn(Element.prototype, 'scrollTop', 'set').mockImplementation((value) => void (scrollTop = clamp(value)));
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const block = Math.max(all().indexOf(this), 0);
    const top = this.matches('.view-panel') ? 0 : above() + block * LINE - scrollTop;
    return { top, bottom: top + LINE, height: LINE } as DOMRect;
  });
});

afterEach(() => {
  cleanup();
  keepMarkdownPlaces(HOST, '/work', new Set());
  vi.restoreAllMocks();
});

const doc = (...added: string[]) => [...added, ...Array.from({ length: 20 }, (_, i) => `line ${i + 1}`)].join('\n\n');
const at = (text: string) =>
  [...document.querySelectorAll('.combine-markdown > *')].find((p) => p.textContent === text)?.getBoundingClientRect().top;

function mount(source: Record<string, string>) {
  const port = new MemoryPanelPort();
  let revision = '1';
  port.autoAnswer(() => content(revision, source[revision]));
  const panel = mountPanel({ port, entry: listed('1'), render: renderSource });
  return {
    ...panel,
    async show(next: string) {
      revision = next;
      panel.update({ entry: listed(next) });
      await vi.waitFor(async () => {
        await flush();
        expect(panel.section().getAttribute('data-shown-revision')).toBe(next);
      });
    },
  };
}

it('keeps the block being read through a revision, a failure line and a remount, and says nothing', async () => {
  const panel = mount({ 1: doc(), 2: doc('new', 'newer'), 4: doc('new') });
  await panel.show('1');
  scrollTop = 5 * LINE + 7;
  panel.section().dispatchEvent(new Event('scroll'));
  expect(at('line 6')).toBe(-7);

  await panel.show('2');
  expect(at('line 6')).toBe(-7);
  expect([...panel.content().querySelectorAll('.combine-changed')].map((p) => p.textContent)).toEqual(['new', 'newer']);
  expect(panel.section().querySelector('[role="status"], [role="alert"], [aria-live]')).toBeNull();

  panel.update({ entry: listed('3', 'failed', { code: 'too_large', message: 'too large', line: null, column: null, snippet: null }) });
  expect(panel.section().querySelector('[role="alert"]')).not.toBeNull();
  expect(at('line 6')).toBe(-7);

  await panel.show('4');
  expect(at('line 6')).toBe(-7);

  // The event of the last scroll hasn't come when the tab is switched.
  scrollTop = 9 * LINE;
  act(() => panel.view.unmount());
  const again = mount({ 1: doc('while', 'it', 'was', 'hidden') });
  await again.show('1');
  expect(at('line 9')).toBe(0);
  expect(again.content().querySelector('.combine-changed')).toBeNull();
});

it('keeps a scroll whose event has not come when it is drawn again with the same props', async () => {
  const panel = mount({ 1: doc() });
  await panel.show('1');
  scrollTop = 3 * LINE;
  panel.section().dispatchEvent(new Event('scroll'));
  scrollTop = 9 * LINE;
  panel.update({});
  expect(at('line 10')).toBe(0);
  panel.update({});
  expect(at('line 10')).toBe(0);
});
