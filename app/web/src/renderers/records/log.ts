import { logLine } from '../../model/records';
import { LogPause } from '../../model/logPause';
import { BARE_ENVELOPE_BYTES, LogRetention, recordBytes } from '../../model/logRetention';
import type { JsonObject, LogLine } from '../../model/records';
import { wall, type ZoneAt } from '../../model/localZone';
import { EVENT_STATES, eventFields, eventLine } from '../../model/eventLines';
import { el, glyph, stateNode } from './dom';
import { INSTANCE_ATTRIBUTE, TERMINAL_ATTRIBUTE } from '../eventNames';
import { registerPlainRecords } from '../plainRecords';

/** Within this many pixels of the end, the log is following its tail. */
const TAIL_SLACK = 4;
const PAUSE_LABEL = 'Pause';

function pausedLabel(newLines: number): string {
  return newLines > 0 ? `Paused · ${newLines} new · Resume` : 'Paused · Resume';
}

/** How often an open log looks whether its day is over. */
const DAY_CHECK_MS = 60_000;

const recordOfLine = new WeakMap<Element, JsonObject>();
/** The day of each line in the reader's zone, of those whose time can be read. */
const dayOfLine = new WeakMap<Element, string>();

function timeNode(row: HTMLElement, line: Pick<LogLine, 'at' | 'day' | 'time' | 'title'>): HTMLElement {
  const time = el('time', 'records-log-time', line.time);
  time.dateTime = line.at;
  time.title = line.title;
  if (line.day !== null) dayOfLine.set(row, line.day);
  return time;
}

/** The part of a selection that is in a log, or null. */
function partIn(scroller: Element, selected: Range): DocumentFragment | null {
  if (!selected.intersectsNode(scroller) || ('checkVisibility' in scroller && !scroller.checkVisibility())) return null;
  const range = selected.cloneRange();
  if (!scroller.contains(range.startContainer)) range.setStart(scroller, 0);
  if (!scroller.contains(range.endContainer)) range.setEnd(scroller, scroller.childNodes.length);
  return range.cloneContents();
}

/** A selected line, or what is selected of it, as text. */
function lineText(row: ParentNode & Node): string {
  for (const said of row.querySelectorAll('.records-event-said')) said.remove();
  // The marks are drawn, so they are no text of the page.
  for (const quote of row.querySelectorAll('.records-event-quote')) quote.replaceWith(`“${quote.textContent}”`);
  const time = row.querySelector<HTMLTimeElement>('.records-log-time');
  const text = row.querySelector('.records-log-text');
  if (time === null && text === null) return row.textContent ?? '';
  return [
    time === null || time.textContent === '' ? '' : time.dateTime,
    row.querySelector('.records-state')?.textContent ?? '',
    text?.textContent ?? '',
  ].filter((part) => part !== '').join(' ');
}

/**
 * Copies lines with their times as given, which mean the same to every reader, one line for each. A
 * selection that holds a line's time and goes past the log copies the lines of logs alone, so that no
 * time of the reader's own gets out without its zone. What lies within the time or the words of one
 * line is copied as it is shown.
 */
function copyLines(event: ClipboardEvent): void {
  if (event.defaultPrevented || event.clipboardData === null) return;
  if (event.target instanceof Element && event.target.closest('input, textarea, [contenteditable="true"]')) return;
  const selection = document.getSelection();
  if (selection === null || selection.rangeCount === 0) return;
  const range = selection.getRangeAt(0);
  const parts = [...document.querySelectorAll('.records-log-scroller')].flatMap((scroller) => partIn(scroller, range) ?? []);
  const timed = parts.some((part) => [...part.querySelectorAll('.records-log-time')].some((time) => time.textContent !== ''));
  // Without a time, only the quotation marks of a log's own selection are worth a hand.
  const within = range.commonAncestorContainer.parentElement?.closest('.records-log') != null;
  if (!timed && !(within && parts.some((part) => part.querySelector('.records-event-quote') !== null))) return;
  const lines = parts.flatMap((part) => {
    const rows = part.querySelectorAll('.records-log-line');
    return [...(rows.length === 0 ? [part] : rows)].map(lineText);
  });
  event.clipboardData.setData('text/plain', lines.filter((line) => line !== '').join('\n'));
  event.preventDefault();
}

/** One row of a log. */
export function lineRow(record: JsonObject, zone: ZoneAt): HTMLElement {
  const line = logLine(record, zone);
  const row = el('div', 'records-log-line');
  recordOfLine.set(row, record);
  row.append(timeNode(row, line));
  row.append(line.level ? stateNode(line.level) : el('span', 'records-log-nolevel'));
  row.append(el('span', 'records-log-text', line.text));
  return row;
}

/**
 * One row of the Events panel's log. Combine's own words are plain; another program's stand between
 * quotation marks, and are named as such to a screen reader, whatever they say. Each name and quote
 * has its own text direction, so none moves the words around it.
 */
export function eventRow(record: JsonObject, zone: ZoneAt): HTMLElement {
  const line = eventLine(record, zone);
  const row = el('div', 'records-log-line');
  if (line.quiet) row.dataset.quiet = '';
  recordOfLine.set(row, eventFields(record));
  const text = el('span', 'records-log-text');
  if (line.who !== null) {
    const name = el('bdi', 'records-event-name', line.who.name);
    name.setAttribute(TERMINAL_ATTRIBUTE, line.who.terminal);
    if (line.who.instance !== null) name.setAttribute(INSTANCE_ATTRIBUTE, line.who.instance);
    name.dataset.focusId = `event/${String(record['at'])}/${String(record['source'])}/${line.who.terminal}`;
    text.append(name);
  }
  line.parts.forEach(({ text: words, theirs }, index) => {
    if (theirs) {
      const quote = el('q', 'records-event-quote', words);
      quote.dir = 'auto';
      quote.title = 'Text from another program';
      text.append(el('span', 'records-event-said', 'Text from another program: '), quote);
    } else if (index === 0 && line.state !== null) {
      const { shape, tone } = EVENT_STATES[line.state];
      const [, before = '', said = words, after = ''] = /^(: )?(.*?)( ?)$/s.exec(words) ?? [];
      const state = el('span', `records-event-state records-tone-${tone}`);
      state.dataset.state = line.state;
      state.append(glyph(shape), el('span', 'records-event-words', said));
      text.append(before, state, after);
    } else {
      // What follows a program's own word for its state is still about the state.
      const tone = line.state === null ? '' : ` records-tone-${EVENT_STATES[line.state].tone}`;
      text.append(el('span', `records-event-words${tone}`, words));
    }
  });
  row.append(timeNode(row, line));
  if (line.level) row.append(stateNode(line.level));
  row.append(text);
  return row;
}

interface LogOptions {
  /** When it is drawn. */
  nowMs: number;
  zone: ZoneAt;
  pause?: LogPause<DocumentFragment> | undefined;
  /** The result text's bytes outside its records. */
  envelope?: number | undefined;
  recordType?: string;
  rowOf?: (record: JsonObject, zone: ZoneAt) => HTMLElement;
}

function droppedLabel(n: number): string {
  return `${n} ${n === 1 ? 'line' : 'lines'} dropped`;
}

/**
 * The lines of a log, tailing the newest. Pausing, by the button or by scrolling up, freezes it
 * until it is resumed or scrolled back to the end. The pause lives in `pause`, which outlives this
 * drawing: a result drawn while paused is held there until resume. Appends keep log retention as
 * the daemon does, counting the result text's `envelope` bytes outside its records, so the rows
 * kept are the ones a re-pull would show. A date stands over the first line of each day, but for the
 * first line of all when that is from today.
 */
export function drawLog(
  records: readonly JsonObject[],
  { nowMs, zone, pause: panelPause, envelope = BARE_ENVELOPE_BYTES, recordType = 'combine/log@1', rowOf = lineRow }: LogOptions,
): HTMLElement {
  const pause = panelPause ?? new LogPause<DocumentFragment>();
  const root = el('div', 'records-log');
  const toolbar = el('div', 'records-toolbar');
  const toggle = el('button', 'records-log-pause', PAUSE_LABEL);
  toggle.type = 'button';
  // One text node for good: a press on a button whose text node is replaced before the release is no click.
  const label = toggle.firstChild as Text;
  toggle.dataset.focusId = 'log-toggle';
  toggle.setAttribute('aria-label', 'Pause log');
  const dropped = el('span', 'records-log-dropped');
  dropped.title = "Lines the stream couldn't show: over its rate, or its loader failed";
  const showDropped = (): void => {
    const n = pause.linesDropped;
    dropped.textContent = droppedLabel(n);
    dropped.hidden = n === 0;
  };
  showDropped();
  toolbar.append(toggle, dropped);
  const scroller = el('div', 'records-log-scroller');
  scroller.setAttribute('role', 'log');
  scroller.setAttribute('aria-live', 'off');
  scroller.setAttribute('aria-label', 'Log');
  scroller.tabIndex = 0;
  scroller.dataset.focusId = 'log-scroller';

  const drawnAt = Date.now();
  const today = (): string => wall(nowMs + Date.now() - drawnAt, zone).slice(0, 10);
  /** The day of the newest line drawn, and before there is one the day it needs no date on. */
  let newestDay = today();
  const datedRow = (record: JsonObject): HTMLElement => {
    const row = rowOf(record, zone);
    const day = dayOfLine.get(row);
    if (day !== undefined && day !== newestDay) row.dataset.day = newestDay = day;
    return row;
  };
  /** The first line loses its place to the next as lines leave, and today becomes yesterday. */
  const dateFirst = (): void => {
    for (const row of scroller.children) {
      const day = dayOfLine.get(row);
      if (day === undefined) continue;
      if (day === today()) delete (row as HTMLElement).dataset.day;
      else (row as HTMLElement).dataset.day = day;
      return;
    }
  };
  for (const record of records) scroller.append(datedRow(record));
  // The document's, since a selection can go past the log. The same listener is added only once.
  document.addEventListener('copy', copyLines);

  // Only the user's scroll away from the tail pauses it. A scroll event our own jump to the tail
  // set off can arrive after the layout has changed (a notice shortening the scroller), so it looks
  // like a scroll away. `userScrolling` is set by input on the scroller and cleared by our jumps.
  let userScrolling = false;
  /** Where the log stood at its last scroll. Its own count as they are made, since their event comes later, maybe after a pause. */
  let lastTop = 0;
  const scrollItself = (top: number): void => {
    scroller.scrollTop = top;
    lastTop = scroller.scrollTop;
  };
  const toEnd = (): void => {
    userScrolling = false;
    scrollItself(scroller.scrollHeight);
  };
  // A swipe along a long line is rarely level: what goes more sideways than up or down isn't a way off the tail.
  const sideways = (event: Event): boolean => event instanceof WheelEvent && Math.abs(event.deltaX) > Math.abs(event.deltaY);
  for (const type of ['wheel', 'touchstart', 'touchmove', 'pointerdown', 'keydown']) {
    scroller.addEventListener(type, (event) => {
      if (!sideways(event)) userScrolling = true;
    }, { passive: true });
  }
  const fromEnd = (): number => scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop;
  // In a fast log the next line's jump comes before the event of the user's scroll, and undoes it. So what
  // is about to scroll up pauses by itself, where there is something above.
  let pausedByScroll = false;
  const scrollsUp = (): void => {
    if (scroller.scrollTop <= 0 || pause.isPaused) return;
    pause.pause();
    pausedByScroll = true;
  };
  // The jump just made can still undo the first of these. The log is then paused at its end, where a scroll
  // down has no event of its own.
  const scrollsDown = (): void => {
    if (pausedByScroll && pause.isPaused && fromEnd() <= TAIL_SLACK) pause.resume();
  };
  scroller.addEventListener('wheel', (event) => {
    if (event.ctrlKey || sideways(event)) return;
    if (event.deltaY < 0) scrollsUp();
    else if (event.deltaY > 0) scrollsDown();
  }, { passive: true });
  scroller.addEventListener('keydown', (event) => {
    if (event.ctrlKey || event.defaultPrevented) return;
    if (event.shiftKey ? event.key === ' ' : ['ArrowUp', 'PageUp', 'Home'].includes(event.key)) scrollsUp();
    else if (!event.shiftKey && ['ArrowDown', 'PageDown', 'End', ' '].includes(event.key)) scrollsDown();
  });
  let touchY = 0;
  scroller.addEventListener('touchstart', (event) => { touchY = event.touches[0]?.clientY ?? 0; }, { passive: true });
  scroller.addEventListener('touchmove', (event) => {
    const y = event.touches[0]?.clientY ?? touchY;
    if (y > touchY) scrollsUp();
    else if (y < touchY) scrollsDown();
    touchY = y;
  }, { passive: true });
  // The lines fill the log, so a press on the log itself is one on its scrollbar, whose moves aren't told.
  scroller.addEventListener('pointerdown', (event) => {
    if (event.target === scroller && event.button === 0) scrollsUp();
  });
  const view = {
    update(): void {
      showDropped();
      if (pause.isPaused) {
        const count = pause.newLines;
        label.data = pausedLabel(count);
        toggle.setAttribute(
          'aria-label',
          count > 0 ? `Resume log, ${count} new ${count === 1 ? 'line' : 'lines'}` : 'Resume log',
        );
        toggle.dataset.paused = 'true';
      } else {
        label.data = PAUSE_LABEL;
        toggle.setAttribute('aria-label', 'Pause log');
        delete toggle.dataset.paused;
        pausedByScroll = false;
        toEnd();
      }
    },
  };
  // Appended rows join the end of the existing ones, which are never rebuilt; the oldest leave past
  // retention. Only the scroll position moves: nothing here takes focus.
  let retention = new LogRetention(envelope, records.map(recordBytes));
  const append = (more: readonly JsonObject[], olderOut: boolean): number => {
    if (olderOut) {
      scroller.replaceChildren();
      retention = new LogRetention(envelope);
      newestDay = today();
    }
    const out = retention.push(more.map(recordBytes));
    const kept = out > scroller.childElementCount ? more.slice(out - scroller.childElementCount) : more;
    for (let i = Math.min(out, scroller.childElementCount); i > 0; i--) scroller.firstElementChild?.remove();
    const rows = document.createDocumentFragment();
    for (const record of kept) rows.append(datedRow(record));
    scroller.append(rows);
    dateFirst();
    toEnd();
    return retention.count;
  };
  pause.drawn(records.length, view, append);
  // Drawn on its own, with no panel to hold results, it is its own shown log.
  if (panelPause === undefined) {
    const own = document.createDocumentFragment();
    pause.bind(own);
    pause.arrive(own);
  }

  // A resize clamps the scroll position to the new end and fires `scroll` too, but moving up; only
  // a scroll down to the end is the user's way back to the tail, not the log's own to its tail or to a line.
  scroller.addEventListener('scroll', () => {
    const top = scroller.scrollTop;
    const movedDown = top > lastTop;
    lastTop = top;
    if (fromEnd() > TAIL_SLACK) {
      if (userScrolling) pause.pause();
      else if (!pause.isPaused) toEnd();
    } else if (movedDown) pause.resume();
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
    // A log that is taken out of the window stops looking at the day; its size changes as it comes back.
    let dayCheck: ReturnType<typeof setTimeout> | null = null;
    const checkDay = (): void => {
      dayCheck = null;
      if (!scroller.isConnected) return;
      const [top, height] = [scroller.scrollTop, scroller.scrollHeight];
      dateFirst();
      // A date over the first line moves those in sight. WebKit may scroll along by itself, which must
      // not pass for the user's way back to the end.
      const grown = scroller.scrollHeight - height;
      if (grown !== 0 && !pause.isPaused) toEnd();
      else if (grown !== 0 && top > 0) scrollItself(top + grown);
      dayCheck = setTimeout(checkDay, DAY_CHECK_MS);
    };
    new ResizeObserver(() => {
      if (dayCheck === null) checkDay();
      if (!pause.isPaused) toEnd();
    }).observe(scroller);
  }

  root.append(toolbar, scroller);
  registerPlainRecords(root, () => ({
    recordType,
    records: [...scroller.children].map((line) => recordOfLine.get(line)!),
    log: {
      pause: () => pause.pause(),
      newest() {
        const { bottom } = scroller.getBoundingClientRect();
        for (let at = scroller.childElementCount - 1; at >= 0; at -= 1) {
          if (scroller.children[at]!.getBoundingClientRect().top < bottom) return at;
        }
        return -1;
      },
      mark(index, reveal) {
        for (const line of scroller.querySelectorAll('[aria-current]')) line.removeAttribute('aria-current');
        const line = index === null ? undefined : scroller.children[index];
        if (line === undefined) return;
        line.setAttribute('aria-current', 'true');
        if (!reveal) return;
        const [view, box] = [scroller.getBoundingClientRect(), line.getBoundingClientRect()];
        const by = box.top < view.top ? box.top - view.top : Math.max(0, box.bottom - view.bottom);
        scrollItself(scroller.scrollTop + by);
      },
    },
  }));
  return root;
}
