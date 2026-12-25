import type { JsonObject } from '../../model/records';

/** What a panel without a View shows, for what is told of a record outside its table or log. */
export interface PlainRecords {
  recordType: string;
  records: readonly JsonObject[];
  /** The table's own identities of its rows; a log's lines have none. */
  keys?: readonly string[];
  log?: {
    pause(): void;
    /** The newest line in sight, -1 when there is none. */
    newest(): number;
    /** Marks a line as the one shown, and scrolls it into sight if asked; null marks none. */
    mark(index: number | null, reveal: boolean): void;
  };
}

const sources = new WeakMap<Element, () => PlainRecords | null>();

export function registerPlainRecords(root: Element, read: () => PlainRecords | null): void {
  sources.set(root, read);
}

/** The records drawn in a panel's content now. A table keeps its place there through newer results. */
export function plainRecords(content: Element): PlainRecords | null {
  const root = content.querySelector(':scope > .combine-records > *');
  return root === null ? null : sources.get(root)?.() ?? null;
}
