import { afterEach, describe, expect, it, vi } from 'vitest';
import { LogPause } from '../../src/model/logPause';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { LOG_RETENTION_BYTES, LOG_RETENTION_LINES } from '../../src/model/logRetention';
import { renderRecords } from '../../src/renderers/records/render';
import { longLines, repull, resultBytes, type LogEnvelope } from '../support/logRepull';

const NOW = Date.parse('2026-12-01T12:00:00Z');

/** Draws records into the document, as the data panel does, and returns the mount point. */
async function draw(
  descriptor: unknown,
  result: unknown,
  onOpen: (url: string) => void = () => undefined,
): Promise<HTMLElement> {
  const parsed = parseDescriptor(descriptor);
  const records = parseResult(result);
  if (parsed === null || records === null) throw new Error('bad fixture');
  const outcome = await renderRecords(parsed, records, { onOpen, nowMs: NOW });
  if (!outcome.ok) throw new Error(outcome.error.message);
  const mount = document.createElement('div');
  mount.append(outcome.fragment);
  document.body.append(mount);
  return mount;
}

afterEach(() => {
  document.body.replaceChildren();
});

const DESCRIPTOR = { record_type: 'combine/log@1' };

function scrollTo(scroller: HTMLElement, top: number): void {
  Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 1000 });
  Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 200 });
  scroller.scrollTop = top;
  scroller.dispatchEvent(new Event('wheel'));
  scroller.dispatchEvent(new Event('scroll'));
}

describe('the log', () => {
  it('draws the time as given, the level glyph and word, and the text', async () => {
    const root = await draw(DESCRIPTOR, [
      { at: '2026-12-01T09:08:07.250+05:30', level: 'error', text: 'boom <b>x</b>' },
      { at: '2026-12-01T09:08:08Z', text: 'plain' },
    ]);
    const lines = root.querySelectorAll('.records-log-line');
    expect(lines).toHaveLength(2);
    const time = lines[0]?.querySelector('.records-log-time') as HTMLElement;
    expect(time.textContent).toBe('09:08:07');
    expect(time.title).toBe('2026-12-01T09:08:07.250+05:30');
    const level = lines[0]?.querySelector('.records-state') as HTMLElement;
    expect(level.textContent).toBe('error');
    expect(level.classList.contains('records-tone-danger')).toBe(true);
    expect(level.querySelector('svg')?.getAttribute('data-glyph')).toBe('cross');
    expect(lines[0]?.querySelector('.records-log-text')?.textContent).toBe('boom <b>x</b>');
    expect(lines[0]?.querySelector('b')).toBeNull();
    expect(lines[1]?.querySelector('.records-state')).toBeNull();
  });

  it('pauses by the button and resumes by it, following the tail again', async () => {
    const root = await draw(DESCRIPTOR, [{ at: '2026-12-01T09:00:00Z', text: 'a' }]);
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    const toggle = root.querySelector('.records-log-pause') as HTMLButtonElement;
    expect(toggle.textContent).toBe('Pause');
    expect(toggle.getAttribute('aria-label')).toBe('Pause log');
    toggle.click();
    expect(toggle.textContent).toBe('Paused · Resume');
    expect(toggle.getAttribute('aria-label')).toBe('Resume log');
    Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 1000 });
    toggle.click();
    expect(toggle.textContent).toBe('Pause');
    expect(scroller.scrollTop).toBe(1000);
  });

  it('pauses when scrolled up and resumes at the end', async () => {
    const root = await draw(DESCRIPTOR, [{ at: '2026-12-01T09:00:00Z', text: 'a' }]);
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    const toggle = root.querySelector('.records-log-pause') as HTMLButtonElement;
    scrollTo(scroller, 100);
    expect(toggle.textContent).toBe('Paused · Resume');
    scrollTo(scroller, 800);
    expect(toggle.textContent).toBe('Pause');
  });

  it('is not paused near the end', async () => {
    const root = await draw(DESCRIPTOR, [{ at: '2026-12-01T09:00:00Z', text: 'a' }]);
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    scrollTo(scroller, 100);
    scrollTo(scroller, 798);
    expect(root.querySelector('.records-log-pause')?.textContent).toBe('Pause');
  });

  it('stays paused when a resize clamps the scroll position to the new end', async () => {
    const root = await draw(DESCRIPTOR, [{ at: '2026-12-01T09:00:00Z', text: 'a' }]);
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    const toggle = root.querySelector('.records-log-pause') as HTMLButtonElement;
    scrollTo(scroller, 800);
    toggle.click();
    expect(toggle.textContent).toBe('Paused · Resume');
    // The window grows: the end moves up, the browser clamps the position and fires `scroll`.
    Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 400 });
    scroller.scrollTop = 600;
    scroller.dispatchEvent(new Event('scroll'));
    expect(toggle.textContent).toBe('Paused · Resume');
    // A deliberate scroll down to the end still resumes.
    scrollTo(scroller, 400);
    Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 400 });
    scroller.scrollTop = 600;
    scroller.dispatchEvent(new Event('scroll'));
    expect(toggle.textContent).toBe('Pause');
  });

  it('does not pause on a scroll its own jump to the tail set off, after the layout changed', async () => {
    const root = await draw(DESCRIPTOR, [{ at: '2026-12-01T09:00:00Z', text: 'a' }]);
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    const toggle = root.querySelector('.records-log-pause') as HTMLButtonElement;
    Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 1000 });
    Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 200 });
    toggle.click();
    toggle.click();
    expect(scroller.scrollTop).toBe(1000);
    // A notice shortens the scroller by 28 px; the scroll event of the jump arrives after, with no input.
    Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 172 });
    scroller.scrollTop = 800;
    scroller.dispatchEvent(new Event('scroll'));
    expect(toggle.textContent).toBe('Pause');
    expect(scroller.scrollTop).toBe(1000);
    // The user's own scroll away still pauses.
    scrollTo(scroller, 100);
    expect(toggle.textContent).toBe('Paused · Resume');
  });
});

describe('the log, appended to', () => {
  const stream = (n: number, from = 0): Array<{ at: string; text: string }> =>
    Array.from({ length: n }, (_, i) => ({ at: '2026-12-01T09:00:00Z', text: `line ${from + i}` }));

  async function drawWithPause(
    count: number,
    base: unknown = stream(count),
  ): Promise<{ root: HTMLElement; pause: LogPause<DocumentFragment> }> {
    const pause = new LogPause<DocumentFragment>();
    const parsed = parseDescriptor(DESCRIPTOR);
    const records = parseResult(base);
    if (parsed === null || records === null) throw new Error('bad fixture');
    const outcome = await renderRecords(parsed, records, { onOpen: () => undefined, nowMs: NOW, logPause: pause });
    if (!outcome.ok) throw new Error(outcome.error.message);
    pause.stamp(outcome.fragment, { resultId: 1, appended: count });
    pause.arrive(outcome.fragment);
    const root = document.createElement('div');
    root.append(outcome.fragment);
    document.body.append(root);
    return { root, pause };
  }

  it('keeps every existing row node over a 400-row burst in 4 calls, and follows the tail', async () => {
    const { root, pause } = await drawWithPause(10);
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    const before = [...scroller.children];
    Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 5000 });
    for (let i = 0; i < 4; i++) pause.append(1, stream(100, 10 + i * 100));
    expect(scroller.children).toHaveLength(410);
    before.forEach((row, i) => expect(scroller.children[i]).toBe(row));
    expect(scroller.scrollTop).toBe(5000);
  });

  it('removes the oldest rows past 5,000', async () => {
    const { root, pause } = await drawWithPause(4990);
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    pause.append(1, stream(20, 4990));
    expect(scroller.children).toHaveLength(5000);
    expect(scroller.firstElementChild?.querySelector('.records-log-text')?.textContent).toBe('line 10');
    expect(scroller.lastElementChild?.querySelector('.records-log-text')?.textContent).toBe('line 5009');
  });

  const texts = (scroller: HTMLElement): Array<string | null | undefined> =>
    [...scroller.children].map((row) => row.querySelector('.records-log-text')?.textContent);

  it('keeps live long lines within 983,040 bytes, the rows a re-pull would show', async () => {
    const envelope: LogEnvelope = {
      as_of: '2026-12-01T09:00:00Z',
      errors: [{ source: 'tail', code: 'partial', message: 'm'.repeat(3000) }],
    };
    const base = longLines(150);
    const { root, pause } = await drawWithPause(150, { type: 'combine/log@1', records: base, ...envelope });
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    const more = longLines(1000, 150);
    for (let i = 0; i < 10; i++) pause.append(1, more.slice(i * 100, i * 100 + 100));
    const expected = repull([...base, ...more], envelope);
    expect(expected.length).toBeLessThan(300);
    expect(resultBytes(expected, envelope)).toBeLessThanOrEqual(LOG_RETENTION_BYTES);
    expect(texts(scroller)).toEqual(expected.map((r) => r.text));
  });

  it('holds long lines while paused, counts every one, and resumes onto a re-pull\'s tail', async () => {
    const base = stream(4000);
    const { root, pause } = await drawWithPause(4000, base);
    const scroller = root.querySelector('[role="log"]') as HTMLElement;
    const toggle = root.querySelector('.records-log-pause') as HTMLButtonElement;
    const input = document.createElement('input');
    document.body.append(input);
    input.focus();
    toggle.click();
    const frozen = [...scroller.children];
    const more = longLines(1000, 4000);
    for (let i = 0; i < 10; i++) pause.append(1, more.slice(i * 100, i * 100 + 100));
    expect([...scroller.children]).toEqual(frozen);
    expect(toggle.textContent).toBe('Paused · 1000 new · Resume');
    expect(document.activeElement).toBe(input);

    toggle.click();
    const expected = repull([...base, ...more]);
    expect(scroller.children.length).toBeLessThanOrEqual(LOG_RETENTION_LINES);
    expect(resultBytes(expected)).toBeLessThanOrEqual(LOG_RETENTION_BYTES);
    expect(texts(scroller)).toEqual(expected.map((r) => r.text));
    expect(toggle.textContent).toBe('Pause');
  });

  it('never moves focus when appending', async () => {
    const { root, pause } = await drawWithPause(5);
    const input = document.createElement('input');
    document.body.append(input);
    input.focus();
    const focus = vi.spyOn(HTMLElement.prototype, 'focus');
    pause.append(1, stream(3, 5));
    expect(document.activeElement).toBe(input);
    expect(focus).not.toHaveBeenCalled();
    expect(root.querySelectorAll('.records-log-line')).toHaveLength(8);
    focus.mockRestore();
  });

  it('shows the dropped count, hidden at 0', async () => {
    const { root, pause } = await drawWithPause(2);
    const span = root.querySelector('.records-log-dropped') as HTMLElement;
    expect(span.hidden).toBe(true);
    pause.setLinesDropped(1);
    expect(span.textContent).toBe('1 line dropped');
    expect(span.hidden).toBe(false);
    pause.setLinesDropped(5);
    expect(span.textContent).toBe('5 lines dropped');
    expect(span.title).toBe("Lines the stream couldn't show: over its rate, or its loader failed");
  });
});
