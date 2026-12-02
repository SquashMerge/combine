import { logLine } from '../../model/records';
import { LogPause } from '../../model/logPause';
import type { JsonObject } from '../../model/records';
import { el, stateNode } from './dom';

/** Within this many pixels of the end, the log is following its tail. */
const TAIL_SLACK = 4;
const PAUSE_LABEL = 'Pause';

function pausedLabel(newLines: number): string {
  return newLines > 0 ? `Paused · ${newLines} new · Resume` : 'Paused · Resume';
}

/**
 * The lines of a log, tailing the newest. Pausing, by the button or by scrolling up, freezes it
 * until it is resumed or scrolled back to the end. The pause lives in `pause`, which outlives this
 * drawing: a result that arrives while paused is held there, not drawn.
 */
export function drawLog(records: readonly JsonObject[], panelPause?: LogPause<DocumentFragment>): HTMLElement {
  const pause = panelPause ?? new LogPause<DocumentFragment>();
  const root = el('div', 'records-log');
  const toolbar = el('div', 'records-toolbar');
  const toggle = el('button', 'records-log-pause', PAUSE_LABEL);
  toggle.type = 'button';
  toggle.setAttribute('aria-label', 'Pause log');
  toolbar.append(toggle);
  const scroller = el('div', 'records-log-scroller');
  scroller.setAttribute('role', 'log');
  scroller.setAttribute('aria-live', 'off');
  scroller.setAttribute('aria-label', 'Log');
  scroller.tabIndex = 0;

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

  const toEnd = (): void => {
    scroller.scrollTop = scroller.scrollHeight;
  };
  const view = {
    update(): void {
      if (pause.isPaused) {
        const count = pause.newLines;
        toggle.textContent = pausedLabel(count);
        toggle.setAttribute(
          'aria-label',
          count > 0 ? `Resume log, ${count} new ${count === 1 ? 'line' : 'lines'}` : 'Resume log',
        );
        toggle.dataset.paused = 'true';
      } else {
        toggle.textContent = PAUSE_LABEL;
        toggle.setAttribute('aria-label', 'Pause log');
        delete toggle.dataset.paused;
        toEnd();
      }
    },
  };
  pause.drawn(records.length, view);
  // Drawn on its own, with no panel to hold results, it is its own shown log.
  if (panelPause === undefined) {
    const own = document.createDocumentFragment();
    pause.bind(own);
    pause.arrive(own);
  }

  scroller.addEventListener('scroll', () => {
    const distance = scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop;
    if (distance > TAIL_SLACK) pause.pause();
    else pause.resume();
  });
  toggle.addEventListener('click', () => {
    if (pause.isPaused) pause.resume();
    else pause.pause();
  });

  // The log is attached after it is drawn, so the tail is found once it has a size.
  if (typeof requestAnimationFrame === 'function') {
    requestAnimationFrame(() => {
      if (!pause.isPaused) toEnd();
    });
  }
  if (typeof ResizeObserver === 'function') {
    new ResizeObserver(() => {
      if (!pause.isPaused) toEnd();
    }).observe(scroller);
  }

  root.append(toolbar, scroller);
  return root;
}
