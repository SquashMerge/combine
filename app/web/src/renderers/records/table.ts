import { resolvePlace, scrollCause, withKeptTop } from '../../model/panelView';
import type { RowPlace, SiteAccess } from '../../model/panelView';
import type { Cell, Column, TableRow } from '../../model/records';
import type { TableDraw, TableHandle, TableSession, TableSort, TableToolbarSlot } from '../../model/tableSession';
import {
  anyFiltered,
  columnLabel,
  columnName,
  columnOrder,
  compareSorted,
  customName,
  emptyTableView,
  fitWidth,
  isFiltered,
  matchingRows,
  offersContains,
  shownColumns,
  shownText,
  valueList,
  withContains,
  withHidden,
  withMoved,
  withName,
  withValueToggled,
  withWidth,
  withoutFilter,
  withoutFilters,
} from '../../model/tableView';
import type { TableViewState } from '../../model/tableView';
import type { createTypeAhead } from '../view/collectionKeys';
import { claimViewEvent, ownsViewEvent, plainViewKey, viewElementIsLive, viewPointerTrigger } from '../view/viewEvents';
import type { ViewEvent, ViewKeyIntent } from '../view/viewEvents';
import {
  FILTER_BUTTON_CLASS,
  RESIZE_CLASS,
  filterButton,
  markFiltered,
  markWidth,
  measuredWidth,
  resizeHandle,
  resizeName,
  template,
  textMeasurer,
} from './columns';
import { el, stateNode } from './dom';
import { registerPlainRecords } from '../plainRecords';
import { PLACE_ATTRIBUTE } from '../valuePlace';
import { openColumnsPopover, openFilterPopover } from './popover';
import type { ColumnChoice, ColumnsPopover, FilterData, FilterPopover } from './popover';

export const ROW_HEIGHT = 28;
export const OVERSCAN = 10;
/** Rows drawn when the table has no height yet, such as in a hidden panel. */
export const UNMEASURED_ROWS = 40;
const UNMEASURED_PAGE = 10;
/** What a fitted column adds to its header's text: room for the sort mark, funnel and padding. */
const HEADER_ROOM = 48;
const CONTAINS_CONTROL = '.records-popover-contains';
/**
 * Every focus the table moves: it never scrolls to the control, so a refresh can't move the
 * scroller. A keyboard move scrolls the row into view itself first (`ensureVisible`).
 */
const NO_SCROLL: FocusOptions = { preventScroll: true };

export interface TablePresentation {
  /** A key for the shown contents and a fresh draw on cache misses. Undefined keeps the native cell. */
  cell(site: {
    row: TableRow;
    rowId: string;
    column: Column;
    columnIndex: number;
  }): {
    key: string;
    /** Where the value is, on a cell whose changes are marked. */
    place?: string;
    draw(owner: Document, defer?: (event: ViewEvent) => boolean): Node | null;
    sync?(content: HTMLElement): void;
  } | undefined;
  column(column: Column): {
    filterable: boolean;
    compare?: (left: TableRow, right: TableRow, descending: boolean) => number;
  };
  collection?: {
    enabled(): boolean;
    focusBeforeDetail?(site: CollectionSite): (() => boolean) | undefined;
    pointer(site: CollectionSite, event: MouseEvent, row?: HTMLElement): boolean;
    key(site: CollectionSite, event: KeyboardEvent, intent: ViewKeyIntent, row?: HTMLElement): boolean;
    textColumn(shown: readonly Column[]): string | undefined;
    matchesSelection(site: CollectionSite): boolean;
    /** The user's own sort, filter or free text brought the held row into view. */
    selectionShown?(): void;
    typeAhead: ReturnType<typeof createTypeAhead>;
    /** Runs after placement, including retained rows whose bound actions may have changed. */
    rowPainted?(rowId: string, element: HTMLElement, shownAt: readonly number[]): void;
    /** A missing row, not a visual replacement at the same slot. */
    rowRetired?(rowId: string): void;
  };
}

interface CollectionSite {
  row: TableRow;
  rowId: string;
  position: number;
}

type CellPresentation = ReturnType<TablePresentation['cell']>;

interface DrawingOptions {
  onOpen: (url: string) => void;
  nowMs: number;
  /** Each row's identity, so a refresh finds the active row again. */
  keys: readonly string[];
  /** The panel's slot right after the row count, which it fills with its status. */
  status?: TableToolbarSlot;
  /**
   * Where this table's sort, free-text box and position live, and a View table's view state, so
   * they outlast this drawing: it starts from what is there and writes every change back. Without
   * it the table keeps its own.
   */
  memory?: SiteAccess;
}

export type ViewTableOptions = DrawingOptions & {
  presentation: TablePresentation;
  /** The row's key, which finds it again in a later draw; null for a row that has none. */
  rowKey?: (rowId: string) => string | null;
  session?: never;
  source?: never;
};

type TableOptions = ViewTableOptions | (DrawingOptions & {
  /** Where the view state lives, so it outlasts this drawing; without it the table keeps its own. */
  session?: TableSession<DocumentFragment>;
  /** What the rows were made from. */
  source?: TableDraw['source'];
  presentation?: never;
  rowKey?: never;
});

interface TableInvalidations {
  removed: ReadonlySet<string>;
  lostSort: ReadonlySet<string>;
  lostFilter: ReadonlySet<string>;
}

/** A drawn table, which a newer result can update in place. */
export interface LiveTable extends TableHandle {
  readonly root: HTMLElement;
  readonly scroller: HTMLElement;
  /**
   * Hooked tables can retire state lost between draws before laying out the new result. `quiet`
   * keeps the update from scrolling to the held row.
   */
  update(draw: TableDraw, invalidations?: TableInvalidations, quiet?: boolean): void;
  /**
   * Repaint using the current layout and controls, including after attachment. `quiet` keeps it
   * from scrolling to the held row.
   */
  setView(view?: TableViewState, quiet?: boolean): void;
  /**
   * Update the hooked collection's held selection and retained cell interactions. `quiet` marks the
   * row without scrolling to it. `fresh` is a new selection not yet shown, not one sent again:
   * where it is shown is then where the user reads. Returns true when it scrolled to it, or it was already in view.
   */
  syncSelection(reveal?: boolean, quiet?: boolean, fresh?: boolean): boolean;
  focusCollectionRow(matches: (rowId: string) => boolean): boolean;
  focusCollectionControl(): boolean;
}

interface PaintedRow {
  node: HTMLElement;
  shows: string;
  /** What each shown cell shows. */
  cells: readonly unknown[];
  /** The shown columns whose cells have a place. */
  places: string;
}

interface Header {
  /** The current draw's column for this id. */
  column: Column;
  node: HTMLElement;
  mark: HTMLElement;
  button: HTMLButtonElement;
  handle: HTMLElement;
}

function textsOf(draw: TableDraw): string[][] {
  return draw.rows.map((row) => row.cells.map((cell) => shownText(cell, draw.nowMs)));
}

/** The text of what isn't hidden, its parts apart. */
function visibleText(node: Node): string {
  if (node instanceof HTMLElement && node.hidden) return '';
  return node.childNodes.length === 0 ? node.textContent ?? '' : [...node.childNodes].map(visibleText).join(' ');
}

/** A sortable, filterable, keyboard-navigable grid that draws only the rows in view. */
export function drawTable(
  columns: readonly Column[],
  rows: readonly TableRow[],
  { onOpen, nowMs, keys, session, presentation, rowKey, memory: given, status, source }: TableOptions,
): LiveTable {
  let memory = given;
  let draw: TableDraw = { columns, rows, keys, nowMs, ...(memory === undefined ? {} : { memory }), ...(source === undefined ? {} : { source }) };
  let texts = textsOf(draw);
  // The table starts from what its panel kept of the last draw: `layout` prunes it to these columns.
  const kept = memory?.read();
  let ownView = kept?.view ?? emptyTableView();
  const view = (): TableViewState => session?.view ?? ownView;

  const root = el('div', 'records-table');
  const toolbar = el('div', 'records-toolbar');
  const filter = el('input', 'records-filter');
  filter.type = 'search';
  filter.placeholder = 'Filter';
  filter.setAttribute('aria-label', 'Filter rows');
  filter.dataset.focusId = 'table-filter';
  const clear = el('button', 'records-clear', 'Clear filters');
  clear.type = 'button';
  clear.dataset.focusId = 'table-clear';
  clear.hidden = true;
  const columnsButton = el('button', 'records-columns-button', 'Columns');
  columnsButton.type = 'button';
  columnsButton.title = 'Show, hide, move and rename columns';
  columnsButton.dataset.focusId = 'table-columns';
  columnsButton.setAttribute('aria-haspopup', 'dialog');
  columnsButton.setAttribute('aria-expanded', 'false');
  const count = el('span', 'records-count');
  count.setAttribute('role', 'status');
  // The count and the panel's status share one line, cut with `…` when it is too narrow.
  const tally = el('span', 'records-tally');
  tally.append(count);
  toolbar.append(filter, columnsButton, clear, tally);
  let detachStatus: (() => void) | undefined;
  if (status !== undefined) {
    const slot = el('span', 'records-status');
    const lead = el('span', 'records-lead');
    clear.before(lead);
    clear.title = 'Clear filters';
    tally.append(slot);
    // What the line says where it is cut. Only when pointed at, since an update can change it every second.
    tally.addEventListener('pointerenter', () => { tally.title = visibleText(tally).replace(/\s+/gu, ' ').trim(); });
    detachStatus = status.attach(slot, lead);
  }

  const scroller = el('div', 'records-scroller');
  const grid = el('div', 'records-grid');
  grid.setAttribute('role', 'grid');
  const head = el('div', 'records-head');
  head.setAttribute('role', 'row');
  const body = el('div', 'records-body');
  const empty = el('p', 'records-empty');
  grid.append(head, body);
  scroller.append(grid);
  root.append(toolbar, scroller, empty);
  if (source !== undefined) registerPlainRecords(root, () => draw.source === undefined ? null : { ...draw.source, keys: draw.keys });

  let sort: TableSort | null = kept?.sort ?? null;
  if (kept !== undefined) filter.value = kept.query;
  let moved = kept?.moved ?? false;
  /** A native table's columns are its session's, so its own layout is its sort and free text. */
  const layoutNow = () => JSON.stringify([presentation === undefined ? null : ownView, sort, filter.value]);
  /** The layout this table last took from its memory or wrote there. */
  let ownLayout = layoutNow();
  // A native table keeps its own scroll while it lives: one created anew starts at a place only if
  // the user moved it there.
  let spot: RowPlace | null = presentation === undefined && !moved ? null : kept?.place ?? null;
  /** Where this table last put or accepted its scroll, which tells the user's scrolls from its own. */
  let seen = { top: 0, left: 0 };
  /** It has a height, so its scroll can be compared with `seen`. */
  let sized = false;
  /** It has been laid out with rows, so its kept position has been applied. */
  let placed = false;
  /** The rows or the scroll changed since the position was last recorded. */
  let dirty = false;
  /** The shown rows' identities and keys, in order. */
  let shownIds: string[] = [];
  let shownKeys: (string | null)[] = [];
  let order: number[] = [];
  let active = 0;
  let activeKey: string | null = null;
  let painted = '';
  let headers: Header[] = [];
  let popover: FilterPopover | null = null;
  let chooser: ColumnsPopover | null = null;
  // An ordinal can return in the very next draw without keeping its old controls or draft.
  const controlIds = presentation === undefined ? undefined : new Map(columns.map(({ id }) => [id, id]));
  let controlSerial = 0;
  /** The columns drawn, in display order, and where each is in the draw's columns. */
  let shown: Column[] = [];
  let shownAt: number[] = [];
  /** The shown columns with `highlight`, by their order; empty without one. A View's cells have their own places. */
  let places = '';
  let templateText = '';
  let disposed = false;
  const collection = presentation?.collection;
  const inactive = () => presentation !== undefined && disposed;
  const controlsInactive = () => inactive() || collection?.enabled() === false;
  let selected: CollectionSite | undefined;
  let viewportHeight = 0;
  let orderedKeys: string[] = [];
  let searchColumn: string | undefined;
  let keyboardReveal: { top: number } | null = null;
  /** The rows last painted, by row identity, each with what its cells show. */
  let rowNodes = new Map<string, PaintedRow>();
  let pendingClick: (CollectionSite & { node: HTMLElement }) | undefined;
  let selectionReveals = 0;

  const currentColumn = (id: string) => draw.columns.find((column) => column.id === id);
  const canFilter = (column: Column) => presentation?.column(column).filterable ?? true;
  const canSort = (column: Column) => presentation === undefined || presentation.column(column).compare !== undefined;

  function canCycle(id: string): boolean {
    if (controlsInactive()) return false;
    if (presentation === undefined) return true;
    const column = shown.find((candidate) => candidate.id === id);
    return column !== undefined && canSort(column);
  }

  function cycle(id: string): void {
    if (sort?.id !== id) sort = { id, descending: false };
    else sort = sort.descending ? null : { id, descending: true };
    refresh('user');
  }

  /** Stores a changed view. A column choice or width keeps the scroll; a filter starts the list at the top. */
  function change(next: TableViewState, cause: 'user' | 'update' = 'user'): void {
    if (inactive()) return;
    if (session !== undefined) session.change(next, draw.columns);
    else ownView = next;
    layout();
    refresh(cause);
  }

  function widthOf(column: Column, header: HTMLElement): number {
    const v = view();
    return Object.hasOwn(v.widths, column.id) ? (v.widths[column.id] as number) : measuredWidth(header);
  }

  function applyTemplate(override?: { id: string; px: number }): void {
    if (inactive()) return;
    const v = view();
    const tracks = shown.map((column) => {
      if (override?.id === column.id) return withWidth(v, column.id, override.px).widths[column.id];
      return Object.hasOwn(v.widths, column.id) ? v.widths[column.id] : undefined;
    });
    const text = template(tracks);
    if (text !== templateText) {
      templateText = text;
      root.style.setProperty('--records-template', text);
    }
  }

  /** What the column is called in the view: its custom name, else its label. */
  function nameOf(column: Column): string {
    return columnName(view(), column);
  }

  /** Fits the column with this id as the current draw has it: its header's name and its cells. */
  function fitColumn(id: string): void {
    if (inactive()) return;
    const index = draw.columns.findIndex((c) => c.id === id);
    const column = draw.columns[index];
    if (column === undefined) return;
    const measure = textMeasurer(root);
    let widest = measure(nameOf(column)) + HEADER_ROOM;
    draw.rows.forEach((row, r) => {
      const cell = row.cells[index];
      if (cell === undefined) return;
      const text = texts[r]?.[index] ?? '';
      widest = Math.max(widest, measure(text) + 16 + (cell.state !== null ? 18 : 0));
    });
    change(withWidth(view(), column.id, fitWidth(widest)), 'update');
  }

  /** A removed column loses its settings, and a disabled filter does not come back on re-enable. */
  function pruneLocalView(invalidations?: TableInvalidations): void {
    const ids = new Set(draw.columns.map((column) => column.id));
    const retained = (id: string) => ids.has(id) && !invalidations?.removed.has(id);
    const retain = <T>(settings: Record<string, T>, keep: (id: string) => boolean): Record<string, T> => {
      const entries = Object.entries(settings);
      const kept = entries.filter(([id]) => keep(id));
      return kept.length === entries.length ? settings : Object.fromEntries(kept);
    };
    ownView = {
      order: ownView.order.filter(retained),
      hidden: ownView.hidden.filter(retained),
      widths: retain(ownView.widths, retained),
      names: retain(ownView.names, retained),
      filters: retain(ownView.filters, (id) => {
        if (invalidations?.removed.has(id) || invalidations?.lostFilter.has(id)) return false;
        const column = currentColumn(id);
        return column !== undefined && canFilter(column);
      }),
    };
  }

  function updateControlIds(removed?: ReadonlySet<string>): void {
    if (controlIds === undefined) return;
    const ids = new Set(draw.columns.map(({ id }) => id));
    // Do not reissue an ID a control can still report during this update.
    const used = new Set(controlIds.values());
    for (const id of controlIds.keys()) {
      if (!ids.has(id) || removed?.has(id)) controlIds.delete(id);
    }
    for (const id of ids) {
      if (controlIds.has(id)) continue;
      let key = id;
      if (removed?.has(id) || used.has(key)) {
        do {
          key = `column-control-${++controlSerial}`;
        } while (ids.has(key) || used.has(key));
      }
      used.add(key);
      controlIds.set(id, key);
    }
  }

  function columnIdForChoice(key: string): string | undefined {
    if (controlIds === undefined) return key;
    for (const [id, controlId] of controlIds) if (controlId === key) return id;
    return undefined;
  }

  function applyPolicy({ column, node, mark, button, handle }: Header): void {
    const sortable = canSort(column);
    const tabIndex = sortable ? 0 : -1;
    if (node.tabIndex !== tabIndex) node.tabIndex = tabIndex;
    if (sortable) {
      if (mark.parentElement === null) node.insertBefore(mark, button.parentElement === node ? button : handle);
    } else {
      node.removeAttribute('aria-sort');
      mark.remove();
    }
    const disabled = !canFilter(column);
    if (button.disabled !== disabled) button.disabled = disabled;
    if (button.disabled) {
      button.remove();
      node.classList.remove('records-header-filtered');
    } else if (button.parentElement === null) node.insertBefore(button, handle);
  }

  /** Draws the shown columns: rebuilds the header when they changed, and sets the template and counts. */
  function layout(invalidations?: TableInvalidations): void {
    if (inactive()) return;
    if (presentation !== undefined) pruneLocalView(invalidations);
    shown = shownColumns(draw.columns, view());
    shownAt = shown.map((column) => draw.columns.indexOf(column));
    places = presentation === undefined && shown.some(({ highlight }) => highlight === true)
      ? JSON.stringify(shown.map(({ id, highlight }) => (highlight === true ? id : null))) : '';
    const removed = invalidations?.removed;
    const rebuild = headers.length !== shown.length || !headers.every(
      (header, i) => header.column.id === shown[i]?.id && !removed?.has(header.column.id),
    );
    const activeElement = document.activeElement;
    const focused = (rebuild || presentation !== undefined) && head.contains(activeElement)
      ? activeElement?.getAttribute('data-focus-id') ?? null
      : null;
    // A replacement at the same ordinal can reuse the focus ID, but not its focus.
    const retiredFocus = focused !== null && removed !== undefined && headers.some(
      ({ column, node }) => removed.has(column.id) && node.contains(activeElement),
    );
    if (rebuild) buildHeaders(removed);
    if (!rebuild || removed?.size) {
      headers.forEach((header, i) => {
        header.column = shown[i] as Column;
        const name = nameOf(header.column);
        const label = header.node.firstElementChild;
        if (label !== null && label.textContent !== name) label.textContent = name;
        const resize = resizeName(name);
        if (header.handle.getAttribute('aria-label') !== resize) header.handle.setAttribute('aria-label', resize);
      });
    }
    if (presentation !== undefined) headers.forEach(applyPolicy);
    if (rebuild) {
      const open = headers.find((header) => header.column.id === popover?.columnId && !header.button.disabled);
      if (open !== undefined) {
        popover?.setOpener(open.button);
        open.button.setAttribute('aria-expanded', 'true');
      }
    }
    if (focused !== null) {
      const control = retiredFocus ? undefined : [...head.querySelectorAll<HTMLElement>('[data-focus-id]')].find(
        (node) => node.dataset.focusId === focused && node.tabIndex >= 0,
      );
      if (control !== undefined) {
        if (control !== activeElement) control.focus(NO_SCROLL);
      } else if (presentation === undefined || focused.startsWith('sort:') || focused.startsWith('filter:')) {
        filter.focus(NO_SCROLL);
      }
      if (inactive()) return;
    }
    root.style.setProperty('--records-columns', String(shown.length));
    grid.setAttribute('aria-colcount', String(shown.length));
    applyTemplate();
    for (const { column, node, handle } of headers) markWidth(handle, widthOf(column, node));
  }

  function buildHeaders(removed?: ReadonlySet<string>): void {
    const surviving = removed?.size ? new Map(headers
      .filter(({ column }) => !removed.has(column.id))
      .map((header) => [header.column.id, header])) : undefined;
    headers = shown.map((column) => surviving?.get(column.id) ?? buildHeader(column));
    const nodes = headers.map(({ node }) => node);
    if (surviving === undefined) head.replaceChildren(...nodes);
    else {
      const focused = nodes.find((node) => node.contains(document.activeElement)) ?? null;
      place(nodes, head, focused);
    }
  }

  function buildHeader(column: Column): Header {
    const node = el('div', 'records-header');
    node.setAttribute('role', 'columnheader');
    node.setAttribute('aria-sort', 'none');
    node.tabIndex = 0;
    node.dataset.focusId = `sort:${column.id}`;
    const mark = el('span', 'records-sort');
    const name = nameOf(column);
    const button = filterButton(column, name, false);
    const controlId = controlIds?.get(column.id);
    const currentHeader = () => inactive() || controlIds?.get(column.id) !== controlId
      ? undefined : headers.find((header) => header.node === node);
    const canUseHeader = () => !controlsInactive() && (presentation === undefined || currentHeader() !== undefined);
    const handle = resizeHandle(column, name, {
      width: () => {
        if (presentation === undefined) return widthOf(column, node);
        const current = currentHeader();
        return current === undefined ? 0 : widthOf(current.column, current.node);
      },
      preview: (px) => {
        if (!canUseHeader()) return;
        if (px === null) applyTemplate();
        else applyTemplate({ id: column.id, px });
      },
      commit: (px) => {
        if (canUseHeader()) change(withWidth(view(), column.id, px), 'update');
      },
      fit: () => {
        if (canUseHeader()) fitColumn(column.id);
      },
    });
    node.append(el('span', 'records-header-label', name), mark, button, handle);
    node.addEventListener('click', (event) => {
      if ((event.target as Element).closest(`.${FILTER_BUTTON_CLASS}, .${RESIZE_CLASS}`) !== null) return;
      if (canUseHeader() && canCycle(column.id)) cycle(column.id);
    });
    node.addEventListener('keydown', (event) => {
      if (event.target !== node || (event.key !== 'Enter' && event.key !== ' ')) return;
      if (!canUseHeader() || !canCycle(column.id)) return;
      event.preventDefault();
      cycle(column.id);
    });
    button.addEventListener('click', () => {
      if (canUseHeader()) togglePopover(column.id);
    });
    return { column, node, mark, button, handle };
  }

  function popoverData(column: Column): FilterData {
    const v = view();
    const list = valueList({ columns: draw.columns, rows: draw.rows, texts, view: v, query: filter.value }, column);
    const contains = Object.hasOwn(v.filters, column.id) ? (v.filters[column.id]?.contains ?? '') : '';
    return { name: columnName(v, column), list, contains };
  }

  // Closing or focusing a dialog can synchronously dispose the table or open a different dialog.
  const canOpenOrRestore = () => presentation === undefined || (!disposed && popover === null && chooser === null);

  function filterHeader(id: string): Header | undefined {
    const header = headers.find((h) => h.column.id === id);
    return header !== undefined && !header.button.disabled && canFilter(header.column) ? header : undefined;
  }

  function closePopover(restoreFocus: boolean): void {
    const closing = popover;
    if (closing === null) return;
    popover = null;
    const header = headers.find((h) => h.column.id === closing.columnId);
    header?.button.setAttribute('aria-expanded', 'false');
    closing.dispose();
    if (!restoreFocus || !canOpenOrRestore()) return;
    const opener = presentation === undefined ? header : filterHeader(closing.columnId);
    opener?.button.focus(NO_SCROLL);
  }

  function retireFilterPopover(): void {
    const hadFocus = popover?.hasFocus();
    closePopover(false);
    if (hadFocus && canOpenOrRestore()) filter.focus(NO_SCROLL);
  }

  function togglePopover(id: string): void {
    if (controlsInactive()) return;
    let header = filterHeader(id);
    if (header === undefined) return;
    if (popover?.columnId === id) {
      closePopover(false);
      return;
    }
    const focusIn = root.contains(document.activeElement);
    const priorChooser = chooser;
    closePopover(false);
    if (presentation === undefined || chooser === priorChooser) closeChooser(false);
    if (presentation !== undefined) {
      if (!canOpenOrRestore()) return;
      header = filterHeader(id);
      if (header === undefined) return;
    }
    const column = currentColumn(id) ?? header.column;
    const changeFilter = (next: (state: TableViewState) => TableViewState, contains = false): void => {
      if (presentation !== undefined) {
        if (controlsInactive() || popover !== opened) return;
        const current = shown.find((candidate) => candidate.id === id);
        if (current === undefined || !canFilter(current) || (contains && !offersContains(current.kind))) return;
      }
      change(next(view()));
    };
    const changeContains = (text: string) => changeFilter((state) => withContains(state, id, text), true);
    const opened = openFilterPopover({
      root,
      opener: header.button,
      column,
      data: popoverData(column),
      // Publish the handle before moving focus, which can dismiss or dispose the dialog.
      focusIn: presentation === undefined && focusIn,
      onToggle: (value) => changeFilter((state) => withValueToggled(state, id, value)),
      onContains: presentation === undefined ? changeContains : () => undefined,
      onClear: () => changeFilter((state) => withoutFilter(state, id)),
      onDismiss: (restoreFocus) => {
        if (presentation === undefined || (!inactive() && popover === opened)) closePopover(restoreFocus);
      },
    });
    popover = opened;
    header.button.setAttribute('aria-expanded', 'true');
    if (presentation === undefined) return;
    const dialog = root.querySelector(':scope > .records-popover-filter');
    // Observe input on the dialog, not on a box that may outlive its column kind.
    dialog?.addEventListener('input', (event) => {
      const input = dialog.querySelector<HTMLInputElement>(CONTAINS_CONTROL);
      if (input !== null && event.target === input) changeContains(input.value);
    });
    if (focusIn) {
      const target = dialog?.querySelector<HTMLElement>(CONTAINS_CONTROL)
        ?? dialog?.querySelector<HTMLElement>('[role="option"][tabindex="0"]')
        ?? dialog?.querySelector<HTMLElement>('.records-popover-clear');
      target?.focus();
    }
  }

  function choices(): ColumnChoice[] {
    const v = view();
    const ids = new Set(shown.map((column) => column.id));
    return columnOrder(draw.columns, v).map((column) => ({
      id: controlIds?.get(column.id) ?? column.id,
      label: columnName(v, column),
      original: columnLabel(column),
      renamed: customName(v, column) !== null,
      shown: ids.has(column.id),
      filtered: isFiltered(v, column),
      only: shown.length === 1 && ids.has(column.id),
    }));
  }

  function closeChooser(restoreFocus: boolean): void {
    const closing = chooser;
    if (closing === null) return;
    chooser = null;
    columnsButton.setAttribute('aria-expanded', 'false');
    closing.dispose();
    if (restoreFocus && canOpenOrRestore()) columnsButton.focus(NO_SCROLL);
  }

  function renameColumn(key: string, name: string): void {
    if (inactive()) return;
    const id = columnIdForChoice(key);
    const column = id === undefined ? undefined : currentColumn(id);
    if (column === undefined) return;
    const state = view();
    const next = withName(state, column, name);
    if (next !== state) change(next, 'update');
  }

  function toggleChooser(): void {
    if (controlsInactive()) return;
    if (chooser !== null) {
      closeChooser(false);
      return;
    }
    const focusIn = root.contains(document.activeElement);
    closePopover(false);
    if (!canOpenOrRestore()) return;
    let closingDraft: ((id: string, name: string) => void) | undefined;
    const ownsChooser = () => !controlsInactive() && chooser === owned;
    const opened = openColumnsPopover({
      root,
      opener: columnsButton,
      choices: choices(),
      focusIn: presentation === undefined && focusIn,
      guardControls: presentation !== undefined,
      onShow: (key, show) => {
        if (presentation !== undefined && !ownsChooser()) return;
        const id = columnIdForChoice(key);
        if (id === undefined) return;
        const state = view();
        const next = withHidden(state, draw.columns, id, !show);
        if (presentation !== undefined && next === state) return;
        if (!show && sort?.id === id) sort = null;
        change(next, 'update');
      },
      onMove: (key, direction) => {
        if (presentation !== undefined && !ownsChooser()) return;
        const id = columnIdForChoice(key);
        if (id === undefined) return;
        const state = view();
        const next = withMoved(state, draw.columns, id, direction);
        if (presentation === undefined || next !== state) change(next, 'update');
      },
      onRename: (id, name) => {
        if (controlsInactive()) return;
        if (presentation === undefined || ownsChooser()) renameColumn(id, name);
        else closingDraft?.(id, name);
      },
      onDismiss: (restoreFocus) => {
        if (presentation === undefined || ownsChooser()) closeChooser(restoreFocus);
      },
    });
    const owned: ColumnsPopover = presentation === undefined ? opened : {
      ...opened,
      dispose() {
        // Normal close keeps the native draft, but redraw only after the old chooser is gone.
        let draft: { id: string; name: string } | undefined;
        closingDraft = (id, name) => { draft = { id, name }; };
        try {
          opened.dispose();
        } finally {
          closingDraft = undefined;
        }
        if (draft !== undefined) renameColumn(draft.id, draft.name);
      },
    };
    chooser = owned;
    columnsButton.setAttribute('aria-expanded', 'true');
    if (presentation !== undefined && focusIn) {
      root.querySelector<HTMLElement>(':scope > .records-popover-columns input:not(:disabled)')?.focus();
    }
  }

  function refreshPopover(): void {
    chooser?.update(choices());
    if (popover === null) return;
    const column = shown.find((c) => c.id === popover?.columnId);
    if (column === undefined || !canFilter(column)) {
      retireFilterPopover();
      return;
    }
    popover.update(column, popoverData(column));
  }

  function visibleRange(): [number, number] {
    const height = scroller.clientHeight;
    if (height === 0) return [0, Math.min(order.length, UNMEASURED_ROWS)];
    const first = Math.floor(scroller.scrollTop / ROW_HEIGHT);
    const last = first + Math.ceil(height / ROW_HEIGHT);
    return [Math.max(0, first - OVERSCAN), Math.min(order.length, last + OVERSCAN)];
  }

  function pageSize(): number {
    const height = scroller.clientHeight;
    return height === 0 ? UNMEASURED_PAGE : Math.max(1, Math.floor(height / ROW_HEIGHT) - 1);
  }

  function siteAt(position: number): CollectionSite | undefined {
    const index = order[position];
    if (index === undefined) return undefined;
    const row = draw.rows[index];
    return row === undefined ? undefined : { row, rowId: draw.keys[index] ?? `#${index}`, position };
  }

  function currentSite(node: HTMLElement): CollectionSite | undefined {
    if (node.parentElement !== body || !collection?.enabled()) return undefined;
    const site = siteAt(Number(node.dataset.position));
    return site !== undefined && rowNodes.get(site.rowId)?.node === node ? site : undefined;
  }

  function eventRow(target: EventTarget | null): HTMLElement | null {
    const element = target instanceof Element ? target : target instanceof Node ? target.parentElement : null;
    const row = element?.closest<HTMLElement>('[data-position]');
    return row?.parentElement === body ? row : null;
  }

  function isCopy(event: ViewEvent): boolean {
    return event instanceof KeyboardEvent && (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'c';
  }

  /** What each cell of a row shows; null for one that isn't there. */
  function cellsShow(index: number, descriptors: readonly CellPresentation[] | undefined): unknown[] {
    const row = draw.rows[index] as TableRow;
    return shownAt.map((c, i) => {
      const cell = row.cells[c];
      if (cell === undefined) return null;
      const title = cell.kind === 'time' && cell.time !== null ? cell.text : null;
      const custom = descriptors?.[i];
      if (custom !== undefined) return ['custom', custom.key, cell.kind, title];
      const native = cell.state !== null
        ? [cell.kind, cell.state.shape, cell.state.tone, cell.state.word, cell.detail, title]
        : [cell.kind, texts[index]?.[c] ?? '', title];
      return descriptors === undefined ? native : ['default', native];
    });
  }

  /** Everything a row's node shows apart from its place: equal for two rows that draw the same. */
  function rowShows(index: number, cells: readonly unknown[], descriptors: readonly CellPresentation[] | undefined): string {
    const row = draw.rows[index] as TableRow;
    return JSON.stringify(
      descriptors === undefined ? [row.url !== null, cells] : [row.url !== null, shown.map((column) => column.id), cells],
    );
  }

  /** Fills a cell without a presentation of its own; `node` may show an older value. */
  function fillCell(node: HTMLElement, cell: Cell, text: string): void {
    node.className = `records-cell records-cell-${cell.kind}`;
    if (cell.state !== null) node.replaceChildren(stateNode(cell.state, cell.detail));
    else node.textContent = text;
    if (cell.kind === 'time' && cell.time !== null) node.title = cell.text;
    else node.removeAttribute('title');
  }

  /**
   * Changes only the cells of `last` that show something else now. The row and its cells stay, so
   * a press on one and a selection in another survive. False when the row has other cells.
   */
  function patchRow(last: PaintedRow, index: number, cells: readonly unknown[]): boolean {
    const row = draw.rows[index] as TableRow;
    if (presentation !== undefined || last.cells.length !== cells.length
      || cells.some((cell, i) => cell === null || last.cells[i] === null)) return false;
    last.node.classList.toggle('records-row-link', row.url !== null);
    for (const [i, c] of shownAt.entries()) {
      if (JSON.stringify(cells[i]) === JSON.stringify(last.cells[i])) continue;
      fillCell(last.node.children[i] as HTMLElement, row.cells[c] as Cell, texts[index]?.[c] ?? '');
    }
    return true;
  }

  function buildRow(index: number, descriptors: readonly CellPresentation[] | undefined): HTMLElement {
    const row = draw.rows[index] as TableRow;
    const node = el('div', row.url === null ? 'records-row' : 'records-row records-row-link');
    node.setAttribute('role', 'row');
    if (collection !== undefined) node.dataset.testid = 'view-table-row';
    for (const [i, c] of shownAt.entries()) {
      const cell = row.cells[c];
      if (cell === undefined) continue;
      const node2 = el('div', '');
      node2.setAttribute('role', 'gridcell');
      const custom = descriptors?.[i];
      if (custom?.place !== undefined) node2.setAttribute(PLACE_ATTRIBUTE, custom.place);
      fillCell(node2, cell, custom === undefined ? texts[index]?.[c] ?? '' : '');
      if (custom !== undefined) {
        node2.replaceChildren();
        const owner = node2.ownerDocument;
        const content = collection === undefined ? custom.draw(owner) : custom.draw(owner, (event) =>
          isCopy(event) || node2.parentElement !== node || event.currentTarget !== node2.firstElementChild
          || currentSite(node) === undefined,
        );
        if (content !== null) node2.append(content);
      }
      node.append(node2);
    }
    return node;
  }

  /**
   * The node for the row at `position`: the one last painted for the same row when it still shows
   * the same or its cells can be changed, else a new one. Either way it is placed and marked for `position`.
   */
  function rowElement(position: number, painted: Map<string, PaintedRow>): HTMLElement {
    const index = order[position] as number;
    const identity = draw.keys[index] ?? `#${index}`;
    const row = draw.rows[index] as TableRow;
    const descriptors = presentation === undefined ? undefined : shownAt.map((columnIndex, i) =>
      row.cells[columnIndex] === undefined ? undefined :
        presentation.cell({ row, rowId: identity, column: shown[i] as Column, columnIndex }),
    );
    const cells = cellsShow(index, descriptors);
    const shows = rowShows(index, cells, descriptors);
    const last = rowNodes.get(identity);
    const node = last !== undefined && (last.shows === shows || patchRow(last, index, cells))
      ? last.node : buildRow(index, descriptors);
    // A reused cell can be another column's now, also when it shows the same text.
    if ((node === last?.node ? last.places : '') !== places) {
      const drawn = shown.filter((_, i) => row.cells[shownAt[i]!] !== undefined);
      for (const [i, { id, highlight }] of drawn.entries()) {
        if (highlight === true) node.children[i]?.setAttribute(PLACE_ATTRIBUTE, id);
        else node.children[i]?.removeAttribute(PLACE_ATTRIBUTE);
      }
    }
    if (collection !== undefined) {
      if (node === last?.node) {
        descriptors?.forEach((descriptor, i) => {
          const content = node.children[i]?.firstElementChild;
          if (content instanceof HTMLElement) descriptor?.sync?.(content);
        });
      }
      const isSelected = String(position === selected?.position);
      if (node.getAttribute('aria-selected') !== isSelected) node.setAttribute('aria-selected', isSelected);
    }
    painted.set(identity, { node, shows, cells, places });
    const rowIndex = String(position + 2);
    if (node.getAttribute('aria-rowindex') !== rowIndex) node.setAttribute('aria-rowindex', rowIndex);
    if (node.dataset.position !== String(position)) node.dataset.position = String(position);
    if (draw.source !== undefined) node.dataset.viewAt = `/${index}`;
    // A fresh row's tabIndex already reads -1, but it needs the attribute to take focus.
    const tabIndex = position === active ? '0' : '-1';
    if (node.getAttribute('tabindex') !== tabIndex) node.setAttribute('tabindex', tabIndex);
    const top = `${position * ROW_HEIGHT}px`;
    if (node.style.top !== top) node.style.top = top;
    return node;
  }

  function paint(force: boolean, restoreFocus = true): void {
    if (inactive()) return;
    const [from, to] = visibleRange();
    const pinned = pendingClick === undefined ? -1 : orderedKeys.indexOf(pendingClick.rowId);
    const keepClicked = pendingClick !== undefined && pinned >= 0 && pinned !== active && (pinned < from || pinned >= to)
      && siteAt(pinned)?.row === pendingClick.row && pendingClick.node.parentElement === body
      && rowNodes.get(pendingClick.rowId)?.node === pendingClick.node
      && !controlsInactive() && viewElementIsLive(pendingClick.node);
    const key = keepClicked ? `${from}:${to}:${active}:${pinned}` : `${from}:${to}:${active}`;
    if (!force && key === painted) return;
    painted = key;
    const focused = document.activeElement;
    const hadFocus = body.contains(focused);
    const positions: number[] = [];
    for (let p = from; p < to; p += 1) positions.push(p);
    if (order.length > 0 && !positions.includes(active)) {
      positions.push(active);
      positions.sort((a, b) => a - b);
    }
    if (keepClicked) {
      positions.push(pinned);
      positions.sort((a, b) => a - b);
    }
    const next = new Map<string, PaintedRow>();
    const nodes = positions.map((position) => rowElement(position, next));
    const previous = rowNodes;
    rowNodes = next;
    if (collection === undefined) place(nodes);
    else place(nodes, body, nodes.find((node) => node.contains(focused)) ?? null);
    if (collection?.rowRetired !== undefined) {
      for (const id of previous.keys()) if (!next.has(id)) collection.rowRetired(id);
    }
    if (collection?.rowPainted !== undefined) {
      for (const [id, { node }] of next) collection.rowPainted(id, node, shownAt);
    }
    if (!restoreFocus || !hadFocus || inactive()) return;
    // The focus may be on a row that isn't the active one: a press gives it before the click is done, and
    // a text selected by dragging is lost with it.
    if (body.contains(focused) || (collection !== undefined && document.activeElement !== document.body)) return;
    // With no row left to hold it, the focus goes to the free-text box, still inside the table.
    if (order.length > 0) focusActive();
    else filter.focus(NO_SCROLL);
  }

  /**
   * Puts `nodes` in order with few moves: the focused node, else the first node already there, stays
   * where it is and the others go around it. Moving a node can lose focus and scroll the browser.
   * An unchanged draw doesn't touch the nodes. Insert new nodes before removing retired ones.
   */
  function place(
    nodes: readonly HTMLElement[], parent = body, focused: Element | null = document.activeElement,
  ): void {
    const keep = new Set<Element>(nodes);
    const neighbour = (node: Element, after: boolean): Element | null => {
      let at = after ? node.nextElementSibling : node.previousElementSibling;
      while (at !== null && !keep.has(at)) at = after ? at.nextElementSibling : at.previousElementSibling;
      return at;
    };
    const anchor = nodes.findIndex((node) => node === focused && node.parentElement === parent);
    const stays = anchor >= 0 ? anchor : nodes.findIndex((node) => node.parentElement === parent);
    if (stays < 0) parent.append(...nodes);
    else {
      for (let k = stays + 1; k < nodes.length; k += 1) {
        const node = nodes[k] as HTMLElement;
        const before = nodes[k - 1] as HTMLElement;
        if (neighbour(before, true) !== node) before.after(node);
      }
      for (let k = stays - 1; k >= 0; k -= 1) {
        const node = nodes[k] as HTMLElement;
        const after = nodes[k + 1] as HTMLElement;
        if (neighbour(after, false) !== node) after.before(node);
      }
    }
    for (const child of [...parent.children]) if (!keep.has(child)) child.remove();
  }

  /** Focuses the active row, unless it has the focus already, without scrolling: the table keeps its scroll. */
  function focusActive(): void {
    if (inactive()) return;
    const row = body.querySelector<HTMLElement>(`[data-position="${active}"]`);
    if (row !== null && row !== document.activeElement) row.focus(NO_SCROLL);
  }

  function ensureVisible(): void {
    const height = scroller.clientHeight;
    if (height === 0) return;
    const top = active * ROW_HEIGHT;
    const room = height - ROW_HEIGHT;
    if (top < scroller.scrollTop) scrollTo(top);
    else if (top + ROW_HEIGHT > scroller.scrollTop + room) scrollTo(top + ROW_HEIGHT - room);
  }

  /** A scroll position held to the content; a rubber-band bounce reads past either end of it. */
  const within = (value: number, max: number): number => Math.max(0, Math.min(value, max));

  /** Every scroll the table makes goes through here, so it isn't taken for the user's. */
  function scrollTo(top: number, left = scroller.scrollLeft): void {
    if (scroller.scrollTop !== top) {
      scroller.scrollTop = top;
      dirty = true;
    }
    if (scroller.scrollLeft !== left) {
      scroller.scrollLeft = left;
      dirty = true;
    }
    seen = { top: scroller.scrollTop, left: scroller.scrollLeft };
  }

  /** Reveal just enough of the fixed-height row, without modifying active state or focus. */
  function revealPosition(position: number): void {
    const height = scroller.clientHeight;
    if (height === 0) return;
    const top = position * ROW_HEIGHT;
    // The sticky header occupies one row of the viewport.
    const bottom = top - Math.max(0, height - 2 * ROW_HEIGHT);
    const scroll = Math.max(bottom, Math.min(scroller.scrollTop, top));
    if (scroll !== scroller.scrollTop) scrollTo(scroll);
  }

  function setActive(position: number, focus: boolean, source?: 'key' | 'pointer' | 'focus'): void {
    if (order.length === 0) return;
    active = Math.min(order.length - 1, Math.max(0, position));
    activeKey = draw.keys[order[active] as number] ?? null;
    if (collection === undefined) {
      if (source !== 'focus') ensureVisible();
    } else {
      if (source !== 'focus') revealPosition(active);
      keyboardReveal = source === 'key' ? { top: scroller.scrollTop } : null;
    }
    paint(true);
    if (focus) focusActive();
    if (source !== 'focus') act();
  }

  function syncHeld(): boolean {
    if (collection === undefined) return false;
    const previous = selected;
    selected = undefined;
    for (let position = 0; position < order.length; position += 1) {
      const site = siteAt(position);
      if (site !== undefined && collection.matchesSelection(site)) {
        selected = site;
        break;
      }
    }
    return previous?.rowId !== selected?.rowId || previous?.position !== selected?.position;
  }

  function revealHeld(position: number): void {
    selectionReveals += 1;
    dirty = true;
    revealPosition(position);
    keyboardReveal = null;
  }

  function remeasureCollection(height: number): void {
    const previousHeight = viewportHeight;
    if (height === previousHeight) return;
    viewportHeight = height;
    if (memory?.returning() === true) return;
    const top = scroller.scrollTop;
    const keyboard = keyboardReveal;
    if (selected !== undefined && keyboard === null) {
      const selectedTop = selected.position * ROW_HEIGHT;
      const wasVisible = selectedTop < top + previousHeight - ROW_HEIGHT && selectedTop + ROW_HEIGHT > top;
      if (previousHeight === 0 || wasVisible) revealHeld(selected.position);
    } else if (keyboard?.top === top && body.contains(document.activeElement)) {
      revealPosition(active);
      keyboard.top = scroller.scrollTop;
    }
  }

  function refreshCollection(cause: 'user' | 'update', quiet: boolean): void {
    if (collection === undefined) return;
    const keys = order.map((index) => draw.keys[index] ?? `#${index}`);
    const column = collection.textColumn(shown);
    const orderChanged = orderedKeys.length !== keys.length || orderedKeys.some((key, i) => key !== keys[i]);
    if (orderChanged || searchColumn !== column) {
      collection.typeAhead.reset();
      keyboardReveal = null;
    }
    orderedKeys = keys;
    searchColumn = column;
    const selectionChanged = syncHeld();
    if (cause === 'user') {
      collection.typeAhead.reset();
      keyboardReveal = null;
      if (selected === undefined) scrollTo(0);
    }
    const height = scroller.clientHeight;
    // A table returning to a position keeps to it, unless the user is the cause.
    const stay = quiet || (cause !== 'user' && memory?.returning() === true);
    if (!stay && selected !== undefined && (selectionChanged || orderChanged || cause === 'user')) {
      revealHeld(selected.position);
      if (cause === 'user') collection.selectionShown?.();
      viewportHeight = height;
    } else if (quiet) viewportHeight = height;
    else remeasureCollection(height);
  }

  /** The row being read, or null with no rows: the held row if it is in view, else the first with a key. */
  function onScreen(): RowPlace | null {
    if (order.length === 0) return null;
    const height = scroller.clientHeight;
    const top = within(scroller.scrollTop, scroller.scrollHeight - height);
    // The sticky header covers the first row's height of the scroller.
    const inView = (position: number) =>
      (position + 1) * ROW_HEIGHT > top && position * ROW_HEIGHT - top < height - ROW_HEIGHT;
    const positions = selected !== undefined && inView(selected.position) ? [selected.position] : [];
    const first = Math.min(order.length - 1, Math.floor(top / ROW_HEIGHT));
    for (let p = first; p < order.length && inView(p); p += 1) positions.push(p);
    const index = positions.find((position) => shownKeys[position] !== null) ?? positions[0] ?? first;
    return {
      key: shownKeys[index] ?? null,
      index,
      offset: index * ROW_HEIGHT - top,
      left: within(scroller.scrollLeft, scroller.scrollWidth - scroller.clientWidth),
      order: shownKeys,
      ...(top < 1 ? { top: true as const } : {}),
    };
  }

  /** What the user moved is what the memory holds, moved here or in the records modal. */
  function takeMoved(now = memory?.read()): void {
    if (now?.moved !== true) return;
    spot = now.place;
    moved = true;
  }

  /**
   * Writes what this table changed. What it didn't stays as the memory holds it, which the records
   * modal may have written since: the layout, and the position unless it was just read (`read`).
   * A detached table writes nothing. `place` says when a position that was just read is stored.
   */
  function remember(read = false, place?: 'now' | 'later'): void {
    if (memory === undefined || inactive() || !root.isConnected) return;
    const columns = presentation === undefined ? null : draw.columns;
    const now = memory.read();
    const text = layoutNow();
    const layout = now === undefined || text !== ownLayout ? { view: ownView, sort, query: filter.value } : now;
    ownLayout = text;
    const position = now === undefined || read ? { place: spot, moved } : now;
    memory.write(
      { view: layout.view, sort: layout.sort, query: layout.query, place: position.place, moved: position.moved },
      columns,
      place,
    );
  }

  function record(next: RowPlace | null, place?: 'now' | 'later'): void {
    spot = next;
    dirty = false;
    remember(true, place);
  }

  /**
   * The user scrolled, pressed, clicked, sorted or filtered: what is on screen is now the position.
   * A table returning to one is back, unless rows are still arriving around the user's row.
   */
  function act(): void {
    if (memory === undefined || inactive() || !root.isConnected || scroller.clientHeight === 0) return;
    moved = true;
    placed = true;
    if (memory.returning() && !(memory.pending() === 'arriving' && order.length > 0)) memory.back();
    record(onScreen(), 'now');
  }

  /** Compares the scroll with where this table left it: a scroll of the user's is an act. */
  function readScroll(): void {
    if (memory === undefined || inactive() || !root.isConnected) return;
    const height = scroller.clientHeight;
    if (height === 0) return;
    const now = { top: scroller.scrollTop, left: scroller.scrollLeft };
    // A browser may drop the scroll of a hidden table: what it has when it shows is no one's act.
    const cause = !sized ? 'clamp' : scrollCause(seen, {
      ...now,
      maxTop: Math.max(0, scroller.scrollHeight - height),
      maxLeft: Math.max(0, scroller.scrollWidth - scroller.clientWidth),
    });
    sized = true;
    if (cause === 'same') return;
    seen = now;
    if (cause === 'user') act();
  }

  /**
   * Puts the kept position's row back. While returning to it, a row that isn't here yet is waited
   * for, and the table is back only once no more rows are arriving.
   */
  function restore(target: RowPlace, returning: boolean): void {
    if (memory === undefined) return;
    const pending = returning ? memory.pending() : null;
    const found = resolvePlace(target, shownKeys, pending, returning);
    if (found === null) {
      if (pending === 'more') scrollTo(0);
      paint(false);
      return;
    }
    scrollTo(
      found.by === 'top' ? 0
        : within(found.index * ROW_HEIGHT - target.offset, scroller.scrollHeight - scroller.clientHeight),
      within(target.left, scroller.scrollWidth - scroller.clientWidth),
    );
    // This height is now laid out, so the next draw doesn't take it as new and reveal the held row.
    // A newer draw that only has an index to go by reveals it as any draw does.
    if (returning || found.by !== 'index') viewportHeight = scroller.clientHeight;
    keyboardReveal = null;
    paint(false);
    if (pending === 'arriving') return;
    if (returning) memory.back();
    // A row returned to keeps its own offset and `left`, which this size may not have let it reach,
    // and so does the very top its `left`. A newer draw records what it shows.
    record(withKeptTop(!returning ? onScreen()
      : found.by === 'top' ? { ...onScreen()!, left: target.left }
        : { ...target, key: shownKeys[found.index] ?? null, index: found.index, order: shownKeys }, memory.read()), 'later');
  }

  /** Lays the position out: returns to it, applies it to a new drawing, or records what is shown. */
  function position(): void {
    if (memory === undefined || inactive() || !root.isConnected || scroller.clientHeight === 0) return;
    if (order.length === 0) {
      // The rows that come back get the position again.
      placed = false;
      return;
    }
    const returning = memory.returning();
    if (returning) takeMoved();
    const first = !placed;
    placed = true;
    if (spot !== null && (returning || first)) restore(spot, returning);
    else if (dirty) record(withKeptTop(onScreen(), memory.read()), 'later');
  }

  function settle(): void {
    if (memory === undefined || inactive() || !root.isConnected) return;
    if (scroller.clientHeight === 0) {
      if (sized) memory.leave();
      sized = false;
      return;
    }
    readScroll();
    position();
  }

  /** `user` is a filter, sort or free-text change, which starts the list at the top; `update` is not. */
  function refresh(cause: 'user' | 'update', quiet = false): void {
    if (inactive()) return;
    readScroll();
    const v = view();
    const { columns: cols, rows: all } = draw;
    const sorted = sort === null ? undefined : shown.find((column) => column.id === sort?.id);
    const compare = sorted === undefined ? undefined : presentation?.column(sorted).compare;
    if (sorted === undefined || (presentation !== undefined && compare === undefined)) sort = null;
    order = matchingRows({ columns: cols, rows: all, texts, view: v, query: filter.value });
    if (sort !== null) {
      if (compare !== undefined) {
        const { descending } = sort;
        order.sort((a, b) => compare(all[a] as TableRow, all[b] as TableRow, descending));
      } else {
        const column = cols.findIndex((c) => c.id === sort?.id);
        const { descending } = sort;
        order.sort((a, b) =>
          compareSorted(
            (all[a] as TableRow).cells[column] as Cell,
            (all[b] as TableRow).cells[column] as Cell,
            descending,
          ),
        );
      }
    }
    for (const { column, node, mark, button } of headers) {
      if (mark.parentElement === node) {
        const state = sort?.id === column.id ? (sort.descending ? 'descending' : 'ascending') : 'none';
        node.setAttribute('aria-sort', state);
        mark.textContent = state === 'ascending' ? '▲' : state === 'descending' ? '▼' : '';
      }
      if (!button.disabled) markFiltered(button, columnName(v, column), isFiltered(v, column));
    }
    const found =
      (cause === 'update' || collection !== undefined) && activeKey !== null
        ? order.findIndex((index) => draw.keys[index] === activeKey)
        : -1;
    active = found >= 0 ? found : Math.min(active, Math.max(0, order.length - 1));
    activeKey = draw.keys[order[active] as number] ?? null;
    if (memory !== undefined) {
      const ids = order.map((index) => draw.keys[index] ?? `#${index}`);
      const rowKeys = ids.map((id) => (rowKey === undefined ? id : rowKey(id)));
      dirty ||= ids.length !== shownIds.length
        || ids.some((id, i) => id !== shownIds[i] || rowKeys[i] !== shownKeys[i]);
      shownIds = ids;
      shownKeys = rowKeys;
    }
    body.style.height = `${order.length * ROW_HEIGHT}px`;
    grid.setAttribute('aria-rowcount', String(order.length + 1));
    const counted = (n: number) => n.toLocaleString('en-US');
    const tallied =
      order.length === all.length ? `${counted(all.length)} rows` : `${counted(order.length)} of ${counted(all.length)} rows`;
    if (count.textContent !== tallied) {
      // The count is news after the user's own filter, not with every update.
      if (cause === 'user') count.removeAttribute('aria-live');
      else count.setAttribute('aria-live', 'off');
      count.textContent = tallied;
    }
    empty.textContent = order.length > 0 ? '' : all.length === 0 ? 'No records' : 'No matching rows';
    empty.hidden = order.length > 0;
    clear.hidden = !anyFiltered(v, cols) && filter.value.trim() === '';
    if (cause === 'user' && collection === undefined) scrollTo(0);
    refreshCollection(cause, quiet);
    refreshPopover();
    paint(true);
    // Every change reaches here: a view change, a sort, the free-text box, and an update's pruning.
    remember();
    if (cause === 'user') act();
    else position();
  }

  function open(position: number): void {
    if (inactive()) return;
    const url = draw.rows[order[position] as number]?.url ?? null;
    if (url !== null) onOpen(url);
  }

  filter.addEventListener('input', () => {
    if (!controlsInactive()) refresh('user');
  });
  columnsButton.addEventListener('click', toggleChooser);
  clear.addEventListener('click', () => {
    if (controlsInactive()) return;
    const inside = root.contains(document.activeElement);
    filter.value = '';
    change(withoutFilters(view()));
    if (inside && !inactive()) filter.focus(NO_SCROLL);
  });
  scroller.addEventListener('scroll', () => {
    // A browser sends at most one scroll event a frame, so this writes at most once a frame.
    readScroll();
    if (collection?.enabled() === false) return;
    if (keyboardReveal?.top !== scroller.scrollTop) keyboardReveal = null;
    paint(false);
  });

  function collectionPointer(event: MouseEvent): void {
    if (collection === undefined) return;
    const trigger = viewPointerTrigger(event);
    const node = eventRow(event.target);
    if (trigger === null || node === null || !ownsViewEvent(node, event)) return;
    const site = currentSite(node);
    if (site === undefined) return;
    if (trigger.kind !== 'click') {
      collection.pointer(site, event);
      return;
    }
    const before = selectionReveals;
    // Intake can move the paint window before we know whether the clicked row can take focus.
    const previousClick = pendingClick;
    pendingClick = { ...site, node };
    const detailCurrent = collection.focusBeforeDetail?.(site);
    const focusFirst = detailCurrent !== undefined;
    try {
      if (focusFirst) node.focus(NO_SCROLL);
      const committed = currentSite(node);
      if (committed?.row === site.row && committed.rowId === site.rowId && detailCurrent?.() !== false) {
        collection.pointer(committed, event, focusFirst ? node : undefined);
      }
    } finally {
      pendingClick = previousClick;
    }
    // Dispatch can synchronously replace or hide this draw.
    const current = currentSite(node);
    if (current?.row !== site.row || current.rowId !== site.rowId || !viewElementIsLive(node)) {
      // Retire a painted click pin even if this draw can no longer take focus or handle scroll.
      paint(false, false);
      return;
    }
    collection.typeAhead.reset();
    // A detail gesture already took its focus; an ordinary row follows the existing reveal path.
    setActive(current.position, !focusFirst, selectionReveals === before ? 'pointer' : 'focus');
    // A click is the user's even where `setActive` took it for a focus change.
    act();
  }

  function movement(key: string, position: number): number | undefined {
    switch (key) {
      case 'ArrowDown': return position + 1;
      case 'ArrowUp': return position - 1;
      case 'Home': return 0;
      case 'End': return order.length - 1;
      case 'PageDown': return position + pageSize();
      case 'PageUp': return position - pageSize();
    }
  }

  function copyShown(event: KeyboardEvent, position: number): void {
    const cells = texts[order[position] as number];
    if (cells === undefined) return;
    event.preventDefault();
    const copied = shownAt.map((c) => cells[c] ?? '');
    navigator.clipboard?.writeText(copied.join('\t')).catch(() => undefined);
  }

  function collectionKey(event: KeyboardEvent): void {
    if (collection === undefined || event.defaultPrevented) return;
    const node = eventRow(event.target);
    if (node === null) return;
    if (isCopy(event)) {
      const site = currentSite(node);
      if (site !== undefined && event.target instanceof Element && viewElementIsLive(event.target)) {
        copyShown(event, site.position);
      }
      return;
    }
    if (!ownsViewEvent(node, event)) return;
    const site = currentSite(node);
    if (site === undefined) return;
    const onRow = event.target === node;
    if (plainViewKey(event)) {
      const next = movement(event.key, site.position);
      if (next !== undefined) {
        if (onRow) {
          collection.typeAhead.reset();
          claimViewEvent(event);
          setActive(next, true, 'key');
        }
        return;
      }
      if (event.key === 'Enter' || event.key === 'Escape') {
        if (onRow && !event.repeat) {
          collection.typeAhead.reset();
          act();
          collection.key(site, event, event.key === 'Enter' ? 'activate' : 'clear', node);
        }
        return;
      }
    }
    if (collection.key(site, event, 'authored') || !onRow || searchColumn === undefined) return;
    const column = draw.columns.findIndex(({ id }) => id === searchColumn);
    const match = collection.typeAhead.find(event, site.position, order.length, (index) =>
      texts[order[index] as number]?.[column]);
    if (match !== -1) {
      claimViewEvent(event);
      setActive(match, true, 'key');
    }
  }

  if (collection !== undefined) {
    body.addEventListener('dblclick', collectionPointer);
    body.addEventListener('contextmenu', collectionPointer);
    body.addEventListener('focusin', (event) => {
      const node = eventRow(event.target);
      if (node === null || !(event.target instanceof Element) || !viewElementIsLive(event.target)) return;
      const site = currentSite(node);
      if (site !== undefined && site.position !== active) {
        collection.typeAhead.reset();
        setActive(site.position, false, 'focus');
      }
    });
  }

  if (collection === undefined) {
    // A press gives a row the focus before its click, or without one when it becomes a drag. The keys
    // act on the row with the focus.
    body.addEventListener('focusin', (event) => {
      const position = Number(eventRow(event.target)?.dataset.position ?? active);
      if (!inactive() && position !== active) setActive(position, false, 'focus');
    });
  }

  body.addEventListener('click', (event) => {
    if (collection !== undefined) {
      collectionPointer(event);
      return;
    }
    if (inactive()) return;
    const row = (event.target as Element).closest<HTMLElement>('[data-position]');
    if (row === null) return;
    const position = Number(row.dataset.position);
    setActive(position, true);
    open(position);
  });
  body.addEventListener('keydown', (event) => {
    if (collection !== undefined) {
      collectionKey(event);
      return;
    }
    if (inactive()) return;
    if (isCopy(event)) {
      copyShown(event, active);
      return;
    }
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const next = movement(event.key, active);
    if (next !== undefined) setActive(next, true);
    else if (event.key === 'Enter') {
      act();
      open(active);
    }
    else return;
    event.preventDefault();
  });

  function update(next: TableDraw, invalidations?: TableInvalidations, quiet = false): void {
    if (disposed) return;
    // The scroll is read against the rows it was made on.
    readScroll();
    if (next.memory !== undefined && next.memory !== memory) {
      // Drawn with another kind: what is on screen stays, so there is nothing to return to.
      memory = next.memory;
      memory.back();
      dirty = true;
    }
    draw = next;
    texts = textsOf(draw);
    const retired = presentation === undefined ? undefined : invalidations;
    updateControlIds(retired?.removed);
    if (retired !== undefined) {
      const { removed, lostSort, lostFilter } = retired;
      if (sort !== null && (removed.has(sort.id) || lostSort.has(sort.id))) sort = null;
      if (popover !== null && (removed.has(popover.columnId) || lostFilter.has(popover.columnId))) {
        retireFilterPopover();
      }
    }
    layout(retired);
    refresh('update', quiet);
  }

  const scrollportObserver = (collection !== undefined || memory !== undefined) && typeof ResizeObserver !== 'undefined'
    ? new ResizeObserver(() => {
      readScroll();
      const remeasure = collection !== undefined && !controlsInactive();
      if (remeasure) remeasureCollection(scroller.clientHeight);
      settle();
      if (remeasure) paint(false);
    })
    : null;
  scrollportObserver?.observe(scroller);

  const live: LiveTable = {
    root,
    scroller,
    get attached() {
      return root.isConnected;
    },
    update,
    setView: (_view, quiet = false) => {
      if (inactive()) return;
      layout();
      refresh('update', quiet);
    },
    settle,
    reseed() {
      const now = memory?.read();
      if (inactive() || now === undefined) return;
      // What the user changed or moved is what the memory holds, so nothing of it is lost here.
      sort = now.sort;
      filter.value = now.query;
      if (presentation !== undefined) ownView = now.view;
      ownLayout = layoutNow();
      takeMoved(now);
      // After the state is taken, so a scroll not yet told keeps the late layout under it.
      readScroll();
      layout();
      refresh('update');
    },
    syncSelection(reveal = true, quiet = false, fresh = false) {
      if (inactive() || collection === undefined) return false;
      readScroll();
      const changed = syncHeld();
      const revealed = !quiet && selected !== undefined && (reveal || changed) && scroller.clientHeight > 0;
      if (revealed) revealHeld((selected as CollectionSite).position);
      paint(true);
      // A new selection shown to a table still returning is where the user now reads.
      if (revealed && memory?.returning() === true) act();
      else if (revealed && fresh) record(onScreen());
      else position();
      return revealed;
    },
    focusCollectionRow(matches) {
      if (inactive() || collection?.enabled() !== true) return false;
      const index = orderedKeys.findIndex(matches);
      if (index === -1) return false;
      setActive(index, true, 'key');
      return body.contains(document.activeElement);
    },
    focusCollectionControl() {
      // This filter belongs to the collection, unlike a control in a bound row.
      if (controlsInactive() || filter.disabled || !viewElementIsLive(filter)) return false;
      filter.focus(NO_SCROLL);
      return document.activeElement === filter;
    },
    dispose() {
      detachStatus?.();
      detachStatus = undefined;
      if (presentation !== undefined) {
        if (disposed) return;
        disposed = true;
        if (collection?.rowRetired !== undefined) {
          for (const id of rowNodes.keys()) collection.rowRetired(id);
        }
        rowNodes.clear();
      }
      scrollportObserver?.disconnect();
      closePopover(false);
      closeChooser(false);
      disposed = true;
    },
  };
  layout();
  refresh('user');
  session?.drawn(live, draw);
  return live;
}
