/** Picking lines of a diff to comment on: a press or a drag on their numbers, and C on a focused line. */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type { BoundDiff } from './binder';
import { anchorOf, linesAround, locate, placeOf } from './diffComments';
import type { DiffAnchor, DiffComments, DiffRange, Picking } from './diffComments';
import { drawnNode } from './diffCopy';
import { findLine, LINE_ROWS, rowsIn, shownIndex } from './diffList';
import { CHUNK_ROWS } from './diffModel';
import type { DiffFile, DiffLine, DisplayRow, Side } from './diffModel';
import { giveBackFocus } from './viewEvents';

/** A number that picks its line. */
const NUMBER = '.combine-view__diff-num[data-n]';

interface Drag {
  side: Side;
  section: number;
  /** The end that stays, and the row it is in. */
  from: DiffLine;
  row: number;
  to: DiffLine;
  /** The side's lines in the hunk, which the range can't leave. */
  within: ReadonlySet<DiffLine>;
  extended: boolean;
}

/** The row at `y`, by the rows mounted, or the last one above it: a card is its line's. */
function indexAt(lines: HTMLElement, y: number): number | null {
  const chunks = [...lines.querySelectorAll<HTMLElement>(':scope > [data-chunk]')];
  const chunk = chunks.find((each) => each.getBoundingClientRect().bottom > y) ?? chunks.at(-1);
  if (chunk === undefined) return null;
  const rows = rowsIn(chunk);
  let low = 0;
  let high = rows.length - 1;
  while (low < high) {
    const middle = Math.floor((low + high) / 2);
    if (rows[middle]!.getBoundingClientRect().bottom > y) high = middle;
    else low = middle + 1;
  }
  if (low > 0 && rows[low]!.getBoundingClientRect().top > y) low -= 1;
  return Number(chunk.dataset.chunk) * CHUNK_ROWS + low;
}

/** `y`, kept within what is in sight of the lines: below their header and in their scroller. */
function inSight(lines: HTMLElement, y: number): number {
  const scroller = lines.closest('.combine-view__list-scroll')?.getBoundingClientRect();
  const header = lines.closest('.combine-view__diff')?.querySelector('h3')?.getBoundingClientRect();
  const top = Math.max(scroller?.top ?? -Infinity, header?.bottom ?? -Infinity);
  return Math.max(top, Math.min(y, (scroller?.bottom ?? Infinity) - 1));
}

/**
 * The click that ends a press on a number is no one's: not the row's, wherever the button is let go,
 * nor another pick after a drag that was dropped.
 */
function swallowClick(): void {
  const events = new AbortController();
  const options = { capture: true, signal: events.signal };
  document.addEventListener('mouseup', () => {
    for (const type of ['click', 'dblclick']) window.addEventListener(type, (event) => event.stopPropagation(), options);
    setTimeout(() => events.abort());
  }, options);
  // The button was let go outside, and nothing said so.
  document.addEventListener('mousedown', () => events.abort(), options);
}

/** A press takes the side it is on; in one column, the new one where the line has it. */
const sideOf = (row: DisplayRow & { type: 'line' }, cell: HTMLElement): Side =>
  cell.dataset.side === 'old' || cell.dataset.side === 'new' ? cell.dataset.side : row.new === null ? 'old' : 'new';

export function usePicking({ node, equals, file, rows, comments }: {
  node: BoundDiff;
  /** The files of the list with this path, where it isn't the only one. */
  equals: readonly BoundDiff[] | undefined;
  file: DiffFile | null;
  /** All the file's rows, those of steps not opened too. */
  rows: readonly DisplayRow[] | null;
  /** Undefined where the file's lines can't be picked. */
  comments: DiffComments | undefined;
}) {
  const [dragged, setDragged] = useState<DiffRange | null>(null);
  const anchor = comments?.picked?.anchor;
  const subject = comments?.subject ?? null;
  const placed = useMemo((): DiffRange | null => {
    if (anchor === undefined || file === null || anchor.path !== node.path) return null;
    const place = placeOf(anchor, { files: [node], subject, complete: true });
    // The same lines of the same version are marked wherever they are. Others only in the one file that has them.
    if (place.at === 'here') return place;
    if (place.at !== 'moved' || equals === undefined) return place.at === 'moved' ? place : null;
    const only = locate(anchor, { files: equals, subject, complete: true });
    return only.place.at === 'moved' && only.node === node ? place : null;
  }, [anchor, equals, file, node, subject]);

  const latest = useRef({ node, file, rows, comments, placed });
  useLayoutEffect(() => { latest.current = { node, file, rows, comments, placed }; });
  const stop = useRef(() => {});
  useEffect(() => () => stop.current(), []);

  /** Takes the native events of the lines, for as long as they are mounted. */
  const listen = useCallback((element: HTMLElement, signal: AbortSignal) => {
    /** The number an event is on, and its line. */
    const numberAt = (event: Event) => {
      const { comments: offered, rows: all } = latest.current;
      const cell = event.target instanceof Element ? event.target.closest<HTMLElement>(NUMBER) : null;
      const line = cell?.closest<HTMLElement>(LINE_ROWS);
      if (offered?.pick === undefined || cell == null || line == null) return null;
      const index = shownIndex(line);
      const row = all?.[index];
      if (row?.type !== 'line') return null;
      const side = sideOf(row, cell);
      return { index, side, line: row[side]! };
    };
    const send = (of: DiffFile, { side, from, to, extended }: Omit<Drag, 'section' | 'row' | 'within'>) => {
      const { comments: offered, node: drawn } = latest.current;
      const made = anchorOf(of, drawn, side, from, to, offered?.subject ?? null);
      if (made !== null) offered?.pick?.(made, { by: 'pointer', extended });
    };

    element.addEventListener('mousedown', (event) => {
      const pressed = event.button === 0 && !event.ctrlKey ? numberAt(event) : null;
      const { file: parsed, rows: all, placed: kept, comments: offered } = latest.current;
      if (pressed === null || parsed === null || all === null) return;
      // No text is selected, and the row doesn't take the focus.
      event.preventDefault();
      stop.current();
      swallowClick();
      let { side, line: from } = pressed;
      let around = linesAround(parsed, side, from);
      const extended = event.shiftKey && kept !== null && offered?.picked?.fixed === false;
      if (extended) {
        // The end nearer to the press moves, and the other one stays.
        const rowOf = (n: number) => all.findIndex((row) => row.type === 'line' && row.section === kept.section && row[kept.side]?.n === n);
        const [first, last] = [rowOf(kept.start), rowOf(kept.end)];
        const row = all[pressed.index - first < last - pressed.index ? last : first];
        if (row?.type !== 'line') return;
        ({ side } = kept);
        from = row[side]!;
        around = linesAround(parsed, side, from);
      }
      if (around === null) return;
      const drag: Drag = {
        side, section: around.section, from, to: from, extended,
        row: all.findIndex((row) => row.type === 'line' && row[side] === from),
        within: new Set(around.lines.map(({ line }) => line)),
      };
      const reach = (index: number) => {
        // Back towards the end that stays, to the first line of that side in its hunk.
        const step = index < drag.row ? 1 : -1;
        let at = index;
        for (; at !== drag.row; at += step) {
          const row = all[at];
          if (row?.type === 'line' && drag.within.has(row[side]!)) break;
        }
        const row = all[at];
        drag.to = row?.type === 'line' ? row[side]! : drag.from;
        const [start, end] = [drag.from.n!, drag.to.n!].sort((a, b) => a - b) as [number, number];
        setDragged((old) => (old !== null && old.start === start && old.end === end && old.side === side ? old
          : { side, section: drag.section, start, end }));
      };
      reach(pressed.index);

      const events = new AbortController();
      const options = { capture: true, signal: events.signal };
      stop.current = () => {
        events.abort();
        stop.current = () => {};
        setDragged(null);
      };
      const done = () => {
        stop.current();
        if (latest.current.rows === all) send(parsed, drag);
      };
      document.addEventListener('mousemove', (move) => {
        // A newer diff, or another layout, has other rows under the pointer.
        if (latest.current.rows !== all) stop.current();
        // The button may be let go outside the window.
        else if ((move.buttons & 1) === 0) done();
        else {
          const index = indexAt(element, inSight(element, move.clientY));
          if (index !== null) reach(index);
        }
      }, options);
      document.addEventListener('mouseup', (up) => {
        if (up.button !== 0) return;
        done();
      }, options);
      window.addEventListener('blur', () => stop.current(), options);
    }, { signal });

    // Without a press before it, a click is a screen reader's.
    element.addEventListener('click', (event) => {
      const pressed = numberAt(event);
      const { file: parsed } = latest.current;
      if (pressed === null || parsed === null) return;
      event.stopPropagation();
      send(parsed, { side: pressed.side, from: pressed.line, to: pressed.line, extended: false });
    }, { signal });
    element.addEventListener('contextmenu', (event) => { if (numberAt(event) !== null) event.stopPropagation(); }, { signal });
  }, []);

  /** C on a line picks its new side, or the only one it has; Shift+C its old side. */
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const { target } = event;
    if (comments?.pick === undefined || file === null || event.key.toLowerCase() !== 'c' || event.defaultPrevented || event.repeat
      || event.ctrlKey || event.altKey || event.metaKey || event.nativeEvent.isComposing
      || !(target instanceof HTMLElement) || !target.matches(LINE_ROWS)) return;
    const row = rows?.[shownIndex(target)];
    if (row?.type !== 'line') return;
    const side = event.shiftKey || row.new === null ? 'old' : 'new';
    const line = row[side];
    const made = line === null ? null : anchorOf(file, node, side, line, line, comments.subject);
    if (made === null) return;
    event.preventDefault();
    event.stopPropagation();
    comments.pick(made, { by: 'key', extended: false });
  };

  return { marked: comments === undefined ? null : dragged ?? placed, listen, onKeyDown };
}

/**
 * Gives the focus back once the box is done with these lines: to the line, if a key picked it and it
 * is still on the page and not `outdated`, else to its file's row. False where the file isn't mounted.
 */
export function focusPicked(panel: ParentNode, anchor: DiffAnchor, by: Picking['by'], outdated = false): boolean {
  const roots = [...panel.querySelectorAll<HTMLElement>('.combine-view__diff[data-path]')]
    .filter(({ dataset }) => dataset.path === anchor.path)
    .flatMap((root) => {
      const item = root.closest<HTMLElement>('li.combine-view__list-item');
      const node = drawnNode(root);
      return item === null || node === undefined ? [] : [{ root, item, node }];
    })
    // A path can be there twice. The lines were picked in the active row, if that has them.
    .sort((a, b) => b.item.tabIndex - a.item.tabIndex);
  if (roots.length === 0) return false;
  const { place, node } = locate(anchor, { files: roots.map((each) => each.node), subject: anchor.subject, complete: true });
  const { root, item } = roots.find((each) => each.node === node) ?? roots[0]!;
  const line = by === 'key' && !outdated && (place.at === 'here' || place.at === 'moved')
    ? findLine(item, root.dataset.key!, { side: place.side, n: place.start, section: place.section }) : null;
  // A review thread's button opened the box, and gets the focus back.
  const url = by === 'key' ? anchor.about?.url : undefined;
  const reviewed = url == null ? undefined : roots.find((each) => each.node.threads?.items.some((thread) => thread.url === url));
  const id = reviewed?.node.threads!.items.find((thread) => thread.url === url)!.id;
  const card = [...reviewed?.root.querySelectorAll<HTMLElement>('[data-thread]') ?? []].find(({ dataset }) => dataset.thread === id);
  giveBackFocus(card?.querySelector<HTMLElement>('[data-address]') ?? line ?? item);
  return true;
}
