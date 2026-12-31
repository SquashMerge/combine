import type { JsonObject } from './records';
import type { TableDraw } from './tableSession';

/** A value is marked when it changes after it stood this long, as this app saw it. */
export const STOOD_MS = 30_000;
/** How long a mark stays. */
export const MARK_MS = 2_000;
/** With more marks than this in sight together, there is none. */
export const MARKS_MAX = 20;

/** A value whose author asked for a mark: where it stands, and what the record says there. */
export interface MarkableValue {
  id: string;
  /** Equal texts are equal values. */
  value: string;
}

/** Names a value's place in the row with this key, so that it is found again wherever the row is drawn. */
export const inRow = (key: string, place: string): string => JSON.stringify(['row', key, place]);

/** Names a place outside the rows. `key` is that of the record the View is drawn from; null in a panel of a single record. */
export const besideRows = (key: string | null, place: string): string => JSON.stringify(['view', key, place]);

/** A record's own key; null when it has none. */
export function recordKey(record: unknown): string | null {
  const key = record !== null && typeof record === 'object' ? (record as JsonObject).key : undefined;
  return typeof key === 'string' && key !== '' ? key : null;
}

/** Whether a result of this type has at most one record, which the panel itself then tells from others. */
export const isSingleRecord = (recordType: string): boolean =>
  recordType === 'combine/issue_detail@1' || recordType === 'combine/pull_request_detail@1';

/** Whether anything in this View asks for a mark. */
export function asksForMarks(view: unknown): boolean {
  if (view === null || typeof view !== 'object') return false;
  return Object.hasOwn(view, 'animate') || Object.values(view).some(asksForMarks);
}

/** The values of a records table's columns with `highlight`, in rows that have a key. */
export function tableValues({ columns, source }: TableDraw): MarkableValue[] {
  const marked = columns.filter(({ highlight }) => highlight === true);
  if (marked.length === 0 || source === undefined) return [];
  return source.records.flatMap((record) => {
    const key = recordKey(record);
    if (key === null) return [];
    const cells = (record.cells ?? {}) as JsonObject;
    return marked.map(({ id, kind }) => {
      const value = cells[id] ?? null;
      const instant = kind === 'time' && typeof value === 'string' ? Date.parse(value) : Number.NaN;
      return { id: inRow(key, id), value: JSON.stringify(Number.isNaN(instant) ? value : instant) };
    });
  });
}

/**
 * Which values changed after standing for a while, and the marks that run. The caller says what is
 * drawn and what of it is in sight.
 */
export class ChangedValues {
  private seen = new Map<string, { value: string; since: number }>();
  private readonly ends = new Map<string, number>();

  /**
   * Takes the values as they are drawn now, and returns those that changed after standing. A value
   * that isn't there any more is forgotten; one that is there twice has no place of its own.
   */
  see(values: readonly MarkableValue[], now: number): Set<string> {
    const next = new Map<string, { value: string; since: number }>();
    const twice = new Set<string>();
    const changed = new Set<string>();
    for (const { id, value } of values) {
      if (next.has(id)) twice.add(id);
      const before = this.seen.get(id);
      if (before?.value === value) next.set(id, before);
      else {
        if (before !== undefined && now - before.since >= STOOD_MS) changed.add(id);
        next.set(id, { value, since: now });
      }
    }
    for (const id of twice) {
      next.delete(id);
      changed.delete(id);
    }
    this.seen = next;
    for (const id of this.ends.keys()) if (!next.has(id)) this.ends.delete(id);
    return changed;
  }

  /** Marks these values. */
  mark(ids: Iterable<string>, now: number): void {
    for (const id of ids) this.ends.set(id, now + MARK_MS);
  }

  /** Ends the marks of these values. */
  unmark(ids: Iterable<string>): void {
    for (const id of ids) this.ends.delete(id);
  }

  /** How many marks run, in sight or not. */
  get running(): number {
    return this.ends.size;
  }

  isMarked(id: string): boolean {
    return this.ends.has(id);
  }

  /** Drops the marks that are over, and returns when the next one is; null when none runs. */
  expire(now: number): number | null {
    let next: number | null = null;
    for (const [id, end] of this.ends) {
      if (end <= now) this.ends.delete(id);
      else next = Math.min(next ?? end, end);
    }
    return next;
  }

  /** Forgets everything: what is drawn next is seen for the first time. */
  clear(): void {
    this.seen = new Map();
    this.ends.clear();
  }
}
