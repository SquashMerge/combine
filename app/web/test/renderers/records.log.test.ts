import { afterEach, describe, expect, it } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';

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
