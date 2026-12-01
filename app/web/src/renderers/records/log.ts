import { logLine } from '../../model/records';
import type { JsonObject } from '../../model/records';
import { el, stateNode } from './dom';

/** Within this many pixels of the end, the log is following its tail. */
const TAIL_SLACK = 4;
const JUMP_LABEL = 'Paused · Jump to latest';

/** The lines of a log, tailing the newest; scrolling up pauses it until the user jumps back. */
export function drawLog(records: readonly JsonObject[]): HTMLElement {
  const root = el('div', 'records-log');
  const scroller = el('div', 'records-log-scroller');
  scroller.setAttribute('role', 'log');
  scroller.setAttribute('aria-live', 'off');
  scroller.setAttribute('aria-label', 'Log');
  scroller.tabIndex = 0;
  const jump = el('button', 'records-log-jump', JUMP_LABEL);
  jump.type = 'button';
  jump.hidden = true;

  for (const record of records) {
    const line = logLine(record);
    const row = el('div', 'records-log-line');
    const time = el('span', 'records-log-time', line.time);
    time.title = line.title;
    row.append(time);
    row.append(line.level ? stateNode(line.level) : el('span', 'records-log-nolevel'));
    row.append(el('span', 'records-log-text', line.text));
    scroller.append(row);
  }

  let paused = false;
  const toEnd = (): void => {
    scroller.scrollTop = scroller.scrollHeight;
  };
  scroller.addEventListener('scroll', () => {
    const distance = scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop;
    paused = distance > TAIL_SLACK;
    jump.hidden = !paused;
  });
  jump.addEventListener('click', () => {
    paused = false;
    jump.hidden = true;
    toEnd();
  });

  // The log is attached after it is drawn, so the tail is found once it has a size.
  if (typeof requestAnimationFrame === 'function') {
    requestAnimationFrame(() => {
      if (!paused) toEnd();
    });
  }
  if (typeof ResizeObserver === 'function') {
    new ResizeObserver(() => {
      if (!paused) toEnd();
    }).observe(scroller);
  }

  root.append(scroller, jump);
  return root;
}
