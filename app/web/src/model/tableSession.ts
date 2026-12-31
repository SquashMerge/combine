import type { SiteAccess } from './panelView';
import type { Column, JsonObject, TableRow } from './records';
import { emptyTableView, parseTableView, serializeTableView } from './tableView';
import type { TableViewState } from './tableView';

/** The save of a changed view waits this long after the last change. */
export const TABLE_VIEW_SAVE_MS = 500;

/** What a table is drawn from. */
export interface TableDraw {
  columns: readonly Column[];
  rows: readonly TableRow[];
  /** Each row's identity (`rowIdentities`). */
  keys: readonly string[];
  nowMs: number;
  /** The records behind the rows, in their order, when the table is a panel's whole content. */
  source?: { recordType: string; records: readonly JsonObject[] };
  /** Where the table keeps how it was left, for the kind this was drawn with. */
  memory?: SiteAccess;
}

/** A drawn table, as the session holds it. */
export interface TableHandle {
  /** Whether it is drawn into the document and can take an update in place. */
  readonly attached: boolean;
  update(draw: TableDraw): void;
  setView(view: TableViewState): void;
  /** Lays its position out again: on every commit of its panel, and when it gets its height. */
  settle(): void;
  /** Takes what its memory holds now, after stored state arrived under it. */
  reseed(): void;
  dispose(): void;
}

/** A table's sort: the column it is sorted by, and which way. */
export interface TableSort {
  id: string;
  descending: boolean;
}

/**
 * A place on a table's toolbar line, right after its row count, that the panel showing the table
 * fills with its own status. The table attaches its slot when it is drawn and detaches it, with the
 * returned function, when it is disposed.
 */
export interface TableToolbarSlot {
  /** `lead` stands before the row count and is never cut. A list of diffs has none: no stream updates it. */
  attach(slot: HTMLElement, lead?: HTMLElement): () => void;
}

interface Drawn {
  handle: TableHandle;
  draw: TableDraw;
}

/**
 * The view state of one panel's table and its live table, kept outside the drawn table because each
 * result draws a new one. A newer result updates the live table in place instead of replacing it.
 * `T` is what a drawn result is shown as.
 */
export class TableSession<T> {
  private state: TableViewState = emptyTableView();
  private live: TableHandle | null = null;
  private onScreen: TableDraw | null = null;
  private pending: Drawn | null = null;
  private bound = new WeakMap<object, Drawn>();
  private seeded: string | undefined;
  private changed = false;

  /** `onChange` gets the entry to store for the view, or null to remove it. */
  constructor(private readonly onChange: (stored: JsonObject | null) => void) {}

  get view(): TableViewState {
    return this.state;
  }

  /** What the live table shows; null when there is none. */
  get shown(): TableDraw | null {
    return this.onScreen;
  }

  /**
   * Applies the stored value. It applies again when the stored value differs from the last one, so
   * late client state shows, until this session makes a change of its own; after that it is ignored.
   */
  seed(stored: unknown): void {
    if (this.changed) return;
    const text = JSON.stringify(stored) ?? 'undefined';
    if (text === this.seeded) return;
    this.seeded = text;
    this.state = parseTableView(stored);
    this.live?.setView(this.state);
  }

  /** The user changed the view. */
  change(view: TableViewState, columns: readonly Column[]): void {
    this.changed = true;
    this.state = view;
    this.onChange(serializeTableView(view, columns));
  }

  settle(): void {
    this.live?.settle();
  }

  reseed(): void {
    this.live?.reseed();
  }

  /** A table was drawn from `draw`; `bind` ties it to what it is shown as. */
  drawn(handle: TableHandle, draw: TableDraw): void {
    this.pending = { handle, draw };
  }

  /** Ties the table just drawn to `payload`. Call it right after `drawn`. */
  bind(payload: T & object): void {
    if (this.pending !== null) this.bound.set(payload, this.pending);
    this.pending = null;
  }

  /**
   * Shows a drawn result. Returns true when the live table took it in place, so the payload is not
   * to be shown; false when the payload is to be shown, and then it is the live table's.
   */
  present(payload: T): boolean {
    const drawn = typeof payload === 'object' && payload !== null ? this.bound.get(payload) : undefined;
    if (drawn === undefined) {
      this.clear();
      return false;
    }
    if (drawn.handle === this.live) return false;
    if (this.live?.attached === true) {
      try {
        this.live.update(drawn.draw);
        drawn.handle.dispose();
        this.onScreen = drawn.draw;
        return true;
      } catch {
        // The live table could not take it; show the new one instead.
      }
    }
    this.live?.dispose();
    this.live = drawn.handle;
    this.onScreen = drawn.draw;
    return false;
  }

  /**
   * A drawn result that will never be shown, such as one a newer draw superseded: its table is
   * disposed, unless it is the live one.
   */
  discard(payload: T): void {
    const drawn = typeof payload === 'object' && payload !== null ? this.bound.get(payload) : undefined;
    if (drawn === undefined || drawn.handle === this.live) return;
    this.bound.delete(payload as T & object);
    drawn.handle.dispose();
  }

  /** What was shown is gone. */
  clear(): void {
    this.live?.dispose();
    this.live = null;
    this.onScreen = null;
  }
}
