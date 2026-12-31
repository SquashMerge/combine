import { act, cleanup, render } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';
import { View } from '../../src/renderers/view/View';
import { geometry } from '../support/viewGeometry';

const NOW = Date.parse('2026-12-01T12:00:00Z');
const PATCH = ['@@ -1,2 +1,2 @@', ' one', '-two', '+2', ''].join('\n');

/** The document's copy listeners, in the order they were added. A log's stays, so a test takes them away. */
let listeners: EventListenerOrEventListenerObject[] = [];

beforeEach(() => {
  const add = document.addEventListener.bind(document);
  vi.spyOn(document, 'addEventListener').mockImplementation((type: string, listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) => {
    if (type === 'copy') listeners.push(listener);
    add(type, listener, options);
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  for (const listener of listeners) document.removeEventListener('copy', listener);
  listeners = [];
  document.body.replaceChildren();
});

async function drawLog(): Promise<void> {
  const outcome = await renderRecords(
    parseDescriptor({ record_type: 'combine/log@1' })!,
    parseResult([{ at: '2026-12-01T09:08:07Z', text: 'logged' }])!,
    { onOpen: () => undefined, nowMs: NOW, zone: () => -300 },
  );
  if (!outcome.ok) throw new Error(outcome.error.message);
  document.body.append(outcome.fragment);
}

function drawDiff(): void {
  geometry({ height: 600, size: () => 100 });
  render(<View view={{ node: 'list', item: { node: 'diff', patch: '/patch', path: '/path' } }}
    records={[{ path: 'a.ts', patch: PATCH }]} nowMs={0} zone={0} />);
}

/** What a selection copies that began at `from` and ended at `to`, or null for the browser's own copy. */
function copied(from: [Node, number], to: [Node, number]): string | null {
  let text: string | null = null;
  act(() => {
    document.getSelection()!.setBaseAndExtent(...from, ...to);
    const event = new Event('copy', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { setData: (_: string, data: string) => { text = data; } } });
    from[0].parentElement!.dispatchEvent(event);
  });
  return text;
}

it.each(['log', 'diff'])('copies the same from a log and a diff when the %s is drawn first', async (first) => {
  if (first === 'log') await drawLog();
  drawDiff();
  if (first === 'diff') await drawLog();
  expect(listeners).toHaveLength(2);
  const time = document.querySelector('.records-log-time')!.firstChild!;
  const logged = document.querySelector('.records-log-text')!.firstChild!;
  const lines = [...document.querySelectorAll('.combine-view__diff-text')].map((line) => line.firstChild!);
  expect(copied([time, 0], [logged, 6])).toBe('2026-12-01T09:08:07Z logged');
  expect(copied([lines[0]!, 0], [lines[2]!, 1])).toBe('one\ntwo\n2');
  // An end in a diff makes it the diff's: its code up to the log, whichever stands above.
  const code = first === 'log' ? 'one\nt' : 'wo\n2';
  expect(copied([time, 0], [lines[1]!, 1])).toBe(code);
  expect(copied([lines[1]!, 1], [logged, 6])).toBe(code);
});
