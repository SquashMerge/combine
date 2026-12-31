import {
  besideRows, ChangedValues, inRow, MARKS_MAX, recordKey, tableValues, type MarkableValue,
} from '../model/changedValues';
import type { TableDraw } from '../model/tableSession';
import { cellPlace, PLACE_ATTRIBUTE, viewPlace } from './valuePlace';
import type { BoundNode } from './view/binder';
import { isPiece } from './view/pieces';
import { viewElementIsLive } from './view/viewEvents';
import './changedMarks.css';

/** On an element with a place, while its mark runs. */
const MARK_ATTRIBUTE = 'data-changed';

/** A record of the panel's own, by its place among them. One inside a record has a longer pointer. */
const ROOT_ROW = /^\/\d+$/;

/** Names a place outside the rows; null when nothing tells the record there from another one. */
type Beside = (place: string) => string | null;

/** The values of a bound View that ask for a mark and have a name. One in a list inside a record has none. */
function viewValues(tree: BoundNode, keys: readonly (string | null)[], beside: Beside): MarkableValue[] {
  const values: MarkableValue[] = [];
  function visit(node: BoundNode, path: string, idOf: Beside): void {
    if (isPiece(node)) {
      const id = node.mark === undefined ? null : idOf(viewPlace(path));
      if (id !== null) values.push({ id, value: node.mark! });
      return;
    }
    const rows = <T extends { at: string }>(all: readonly T[], each: (row: T, index: number, id: (place: string) => string) => void) =>
      all.forEach((row, index) => {
        const key = ROOT_ROW.test(row.at) ? keys[Number(row.at.slice(1))] ?? null : null;
        if (key !== null) each(row, index, (place) => inRow(key, place));
      });
    switch (node.node) {
      case 'stack':
      case 'row':
      case 'section':
        node.children.forEach((child, i) => visit(child, `${path}/children/${i}`, idOf));
        return;
      case 'fields':
        node.fields.forEach(({ value }, i) => visit(value, `${path}/fields/${i}/value`, idOf));
        return;
      case 'list':
        rows(node.items, ({ item }, i, id) => visit(item, `${path}/items/${i}/item`, id));
        return;
      case 'table':
        rows(node.rows, ({ cells }, _, id) => cells.forEach((cell, i) => {
          if (isPiece(cell) && cell.mark !== undefined) values.push({ id: id(cellPlace(path, i)), value: cell.mark });
        }));
    }
  }
  visit(tree, '', beside);
  return values;
}

/** What a browser draws of an element, cut by all that scrolls or cuts around it. */
function inSight(element: Element, clips: Map<Element, { top: number; bottom: number; left: number; right: number }>): boolean {
  let { top, bottom, left, right } = element.getBoundingClientRect();
  if (right <= left || bottom <= top || !viewElementIsLive(element)) return false;
  const cut = (by: { top: number; bottom: number; left: number; right: number }) => {
    top = Math.max(top, by.top);
    bottom = Math.min(bottom, by.bottom);
    left = Math.max(left, by.left);
    right = Math.min(right, by.right);
  };
  for (let around = element.parentElement; around !== null; around = around.parentElement) {
    let clip = clips.get(around);
    if (clip === undefined) {
      const { overflowX, overflowY } = getComputedStyle(around);
      const box = around.getBoundingClientRect();
      const across = overflowX !== 'visible' && overflowX !== '';
      const down = overflowY !== 'visible' && overflowY !== '';
      // A table's header stays over the first of its rows in sight.
      const head = down ? around.querySelector(':scope > .records-grid > .records-head') : null;
      clip = {
        top: head !== null ? head.getBoundingClientRect().bottom : down ? box.top : -Infinity,
        bottom: down ? box.bottom : Infinity,
        left: across ? box.left : -Infinity,
        right: across ? box.right : Infinity,
      };
      clips.set(around, clip);
    }
    cut(clip);
  }
  cut({ top: 0, left: 0, bottom: window.innerHeight, right: window.innerWidth });
  return right > left && bottom > top;
}

/** What the marks belong to: with another one, what was seen before says nothing about what is drawn now. */
export interface MarkScope {
  /** The panel's own version and what its result was loaded for. */
  id: string;
  session: unknown;
  result: string | undefined;
}

const NO_SCOPE: MarkScope = { id: '', session: undefined, result: undefined };

/**
 * Marks the values of one panel that changed, for a while and with an attribute alone: nothing is
 * drawn again, moved, focused or announced. The panel tells it of every drawing, and it outlives
 * the tables and Views that a newer result replaces.
 */
export class ChangedMarks {
  private readonly values = new ChangedValues();
  private keys: readonly (string | null)[] = [];
  private beside: Beside = () => null;
  /** Whether what was drawn last asks for marks. A panel that asks for none costs nothing. */
  private asked = false;
  private scope: MarkScope = NO_SCOPE;
  /**
   * The scope's `id` changed while its older result was still on screen: the next result starts anew too.
   * After a new connection alone the result on screen is already the one that counts.
   */
  private owed = false;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private observer: MutationObserver | null = null;

  constructor(
    private readonly root: () => HTMLElement | null,
    private readonly now: () => number,
    private readonly scopeNow: () => MarkScope,
  ) {}

  /** A records table was drawn or updated from `draw`. */
  table(draw: TableDraw): void {
    if (!draw.columns.some(({ highlight }) => highlight === true)) return this.nothing();
    this.drawn(tableValues(draw), draw.source?.records.map(recordKey) ?? [], () => null);
  }

  /**
   * A View that asks for marks was drawn or updated. `keyAt` names a row by the panel's own keys,
   * where it has them. With `single` its one record needs no key.
   */
  view(tree: BoundNode, records: readonly unknown[], keyAt: ((at: string) => string | null) | undefined, single = false): void {
    const keys = records.map((record, index) => keyAt?.(`/${index}`) ?? recordKey(record));
    const key = keys[0] ?? null;
    const named = key !== null || (single && records.length === 1);
    const beside: Beside = (place) => (named ? besideRows(key, place) : null);
    this.drawn(viewValues(tree, keys, beside), keys, beside);
  }

  /** What is drawn now asks for no mark. */
  nothing(): void {
    if (!this.asked) return;
    this.reset();
    this.asked = false;
    this.keys = [];
    this.scope = NO_SCOPE;
  }

  /** Ends the marks and forgets what was seen. */
  reset(): void {
    if (!this.asked) return;
    this.values.clear();
    this.apply();
  }

  private drawn(values: readonly MarkableValue[], keys: readonly (string | null)[], beside: Beside): void {
    this.asked = true;
    const scope = this.scopeNow();
    const other = scope.id !== this.scope.id;
    if (other || scope.session !== this.scope.session) {
      this.values.clear();
      this.owed = (other || this.owed) && scope.result === this.scope.result;
    } else if (this.owed && scope.result !== this.scope.result) {
      this.values.clear();
      this.owed = false;
    }
    this.scope = scope;
    this.keys = keys;
    this.beside = beside;
    const now = this.now();
    this.values.expire(now);
    const changed = this.values.see(values, now);
    if (changed.size > 0 && !document.hidden) this.values.mark(this.seenOf(changed), now);
    this.apply();
  }

  /** Those of `changed` in the part of the panel that is in sight; by default no more than settle that they are too many. */
  private seenOf(changed: ReadonlySet<string>, most = MARKS_MAX + 1): Set<string> {
    const found = new Set<string>();
    const clips = new Map();
    for (const element of this.elements()) {
      const id = this.idOf(element);
      if (id === null || !changed.has(id) || found.has(id) || !inSight(element, clips)) continue;
      found.add(id);
      if (found.size >= most) break;
    }
    return found;
  }

  /** All with a place, and those that lost it to another column with a mark on them. */
  private elements(): Iterable<Element> {
    return this.root()?.querySelectorAll(`[${PLACE_ATTRIBUTE}], [${MARK_ATTRIBUTE}]`) ?? [];
  }

  private idOf(element: Element): string | null {
    const place = element.getAttribute(PLACE_ATTRIBUTE);
    if (place === null) return null;
    const at = element.closest('[data-view-at]')?.getAttribute('data-view-at');
    if (at == null) return this.beside(place);
    const key = ROOT_ROW.test(at) ? this.keys[Number(at.slice(1))] ?? null : null;
    return key === null ? null : inRow(key, place);
  }

  /** Shows the marks that run on what is drawn now, and waits for the next one to end. */
  private readonly apply = (): void => {
    clearTimeout(this.timer);
    const now = this.now();
    this.values.expire(now);
    if (this.values.running > MARKS_MAX) this.limit();
    const end = this.values.expire(now);
    for (const element of this.elements()) {
      const id = this.idOf(element);
      const marked = id !== null && this.values.isMarked(id);
      if (marked !== element.hasAttribute(MARK_ATTRIBUTE)) element.toggleAttribute(MARK_ATTRIBUTE, marked);
    }
    const root = this.root();
    if (end === null || root === null) {
      this.observer?.disconnect();
      this.observer = null;
      window.removeEventListener('scroll', this.scrolled, true);
      return;
    }
    this.timer = setTimeout(this.apply, end - now);
    if (this.observer !== null) return;
    // What a scroll, a sort or the columns draw or move gets its marks before it is painted.
    this.observer = new MutationObserver(this.apply);
    this.observer.observe(root, {
      childList: true, subtree: true, attributeFilter: [PLACE_ATTRIBUTE, 'data-position', 'data-view-at'],
    });
    window.addEventListener('scroll', this.scrolled, { capture: true, passive: true });
  };

  /** Rows drawn ahead come in sight without being drawn. */
  private readonly scrolled = (): void => {
    if (this.values.running > MARKS_MAX) this.apply();
  };

  /** Ends the marks in sight when they are too many together. Those out of sight keep their own end. */
  private limit(): void {
    const running = new Set<string>();
    for (const element of this.elements()) {
      const id = this.idOf(element);
      if (id !== null && this.values.isMarked(id)) running.add(id);
    }
    const seen = running.size > MARKS_MAX ? this.seenOf(running, Infinity) : running;
    if (seen.size > MARKS_MAX) this.values.unmark(seen);
  }
}
