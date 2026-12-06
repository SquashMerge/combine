import type { Cell, Column, TableRow } from '../../model/records';
import type { TableDraw, TableHandle, TableSession } from '../../model/tableSession';
import {
  anyFiltered,
  columnLabel,
  columnName,
  columnOrder,
  compareCells,
  customName,
  emptyTableView,
  fitWidth,
  isFiltered,
  matchingRows,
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
import { openColumnsPopover, openFilterPopover } from './popover';
import type { ColumnChoice, ColumnsPopover, FilterData, FilterPopover } from './popover';

export const ROW_HEIGHT = 28;
export const OVERSCAN = 10;
/** Rows drawn when the table has no height yet, such as in a hidden panel. */
export const UNMEASURED_ROWS = 40;
const UNMEASURED_PAGE = 10;
/** What a fitted column adds to its header's text: room for the sort mark, funnel and padding. */
const HEADER_ROOM = 48;
/**
 * Every focus the table moves: it never scrolls to the control, so a refresh can't move the
 * scroller. A keyboard move scrolls the row into view itself first (`ensureVisible`).
 */
const NO_SCROLL: FocusOptions = { preventScroll: true };

interface TableOptions {
  onOpen: (url: string) => void;
  nowMs: number;
  /** Each row's identity, so a refresh finds the active row again. */
  keys: readonly string[];
  /** Where the view state lives, so it outlasts this drawing; without it the table keeps its own. */
  session?: TableSession<DocumentFragment>;
}

/** A drawn table, which a newer result can update in place. */
export interface LiveTable extends TableHandle {
  readonly root: HTMLElement;
}

interface Sort {
  id: string;
  descending: boolean;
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

/** A sortable, filterable, keyboard-navigable grid that draws only the rows in view. */
export function drawTable(
  columns: readonly Column[],
  rows: readonly TableRow[],
  { onOpen, nowMs, keys, session }: TableOptions,
): LiveTable {
  let draw: TableDraw = { columns, rows, keys, nowMs };
  let texts = textsOf(draw);
  let ownView = emptyTableView();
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
  toolbar.append(filter, columnsButton, clear, count);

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

  let sort: Sort | null = null;
  let order: number[] = [];
  let active = 0;
  let activeKey: string | null = null;
  let painted = '';
  let headers: Header[] = [];
  let popover: FilterPopover | null = null;
  let chooser: ColumnsPopover | null = null;
  /** The columns drawn, in display order, and where each is in the draw's columns. */
  let shown: Column[] = [];
  let shownAt: number[] = [];
  let templateText = '';
  let disposed = false;
  /** The rows last painted, by row identity, each with what its cells show. */
  let rowNodes = new Map<string, { node: HTMLElement; shows: string }>();

  function focusById(container: Element, id: string): boolean {
    for (const node of container.querySelectorAll<HTMLElement>('[data-focus-id]')) {
      if (node.getAttribute('data-focus-id') === id) {
        node.focus(NO_SCROLL);
        return true;
      }
    }
    return false;
  }

  function cycle(column: Column): void {
    if (sort?.id !== column.id) sort = { id: column.id, descending: false };
    else sort = sort.descending ? null : { id: column.id, descending: true };
    refresh('user');
  }

  /** Stores a changed view. A column choice or width keeps the scroll; a filter starts the list at the top. */
  function change(next: TableViewState, cause: 'user' | 'update' = 'user'): void {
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

  /** Draws the shown columns: rebuilds the header when they changed, and sets the template and counts. */
  function layout(): void {
    shown = shownColumns(draw.columns, view());
    shownAt = shown.map((column) => draw.columns.indexOf(column));
    if (headers.length === shown.length && headers.every((header, i) => header.column.id === shown[i]?.id)) {
      headers.forEach((header, i) => {
        header.column = shown[i] as Column;
        const name = nameOf(header.column);
        const label = header.node.firstElementChild;
        if (label !== null && label.textContent !== name) label.textContent = name;
        const resize = resizeName(name);
        if (header.handle.getAttribute('aria-label') !== resize) header.handle.setAttribute('aria-label', resize);
      });
    } else buildHeaders();
    root.style.setProperty('--records-columns', String(shown.length));
    grid.setAttribute('aria-colcount', String(shown.length));
    applyTemplate();
    for (const { column, node, handle } of headers) markWidth(handle, widthOf(column, node));
  }

  function buildHeaders(): void {
    const focused = head.contains(document.activeElement)
      ? (document.activeElement as HTMLElement).getAttribute('data-focus-id')
      : null;
    headers = shown.map((column) => {
      const node = el('div', 'records-header');
      node.setAttribute('role', 'columnheader');
      node.setAttribute('aria-sort', 'none');
      node.tabIndex = 0;
      node.dataset.focusId = `sort:${column.id}`;
      const mark = el('span', 'records-sort');
      const name = nameOf(column);
      const button = filterButton(column, name, false);
      const handle = resizeHandle(column, name, {
        width: () => widthOf(column, node),
        preview: (px) => {
          if (px === null) applyTemplate();
          else applyTemplate({ id: column.id, px });
        },
        commit: (px) => change(withWidth(view(), column.id, px), 'update'),
        fit: () => fitColumn(column.id),
      });
      node.append(el('span', 'records-header-label', name), mark, button, handle);
      node.addEventListener('click', (event) => {
        if ((event.target as Element).closest(`.${FILTER_BUTTON_CLASS}, .${RESIZE_CLASS}`) !== null) return;
        cycle(column);
      });
      node.addEventListener('keydown', (event) => {
        if (event.target !== node || (event.key !== 'Enter' && event.key !== ' ')) return;
        event.preventDefault();
        cycle(column);
      });
      button.addEventListener('click', () => togglePopover(column.id));
      return { column, node, mark, button, handle };
    });
    head.replaceChildren(...headers.map((header) => header.node));
    const open = headers.find((header) => header.column.id === popover?.columnId);
    if (open !== undefined) {
      popover?.setOpener(open.button);
      open.button.setAttribute('aria-expanded', 'true');
    }
    // A focused header whose column went hands the focus to the free-text box.
    if (focused !== null && !focusById(head, focused)) filter.focus(NO_SCROLL);
  }

  function popoverData(column: Column): FilterData {
    const v = view();
    const list = valueList({ columns: draw.columns, rows: draw.rows, texts, view: v, query: filter.value }, column);
    const contains = Object.hasOwn(v.filters, column.id) ? (v.filters[column.id]?.contains ?? '') : '';
    return { name: columnName(v, column), list, contains };
  }

  function closePopover(restoreFocus: boolean): void {
    const closing = popover;
    if (closing === null) return;
    popover = null;
    const header = headers.find((h) => h.column.id === closing.columnId);
    header?.button.setAttribute('aria-expanded', 'false');
    closing.dispose();
    if (restoreFocus) header?.button.focus(NO_SCROLL);
  }

  function togglePopover(id: string): void {
    if (popover?.columnId === id) {
      closePopover(false);
      return;
    }
    const header = headers.find((h) => h.column.id === id);
    if (header === undefined) return;
    const focusIn = root.contains(document.activeElement);
    closePopover(false);
    closeChooser(false);
    const column = draw.columns.find((c) => c.id === id) ?? header.column;
    popover = openFilterPopover({
      root,
      opener: header.button,
      column,
      data: popoverData(column),
      focusIn,
      onToggle: (value) => change(withValueToggled(view(), column.id, value)),
      onContains: (text) => change(withContains(view(), column.id, text)),
      onClear: () => change(withoutFilter(view(), column.id)),
      onDismiss: closePopover,
    });
    header.button.setAttribute('aria-expanded', 'true');
  }

  function choices(): ColumnChoice[] {
    const v = view();
    const ids = new Set(shown.map((column) => column.id));
    return columnOrder(draw.columns, v).map((column) => ({
      id: column.id,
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
    if (restoreFocus) columnsButton.focus(NO_SCROLL);
  }

  function toggleChooser(): void {
    if (chooser !== null) {
      closeChooser(false);
      return;
    }
    const focusIn = root.contains(document.activeElement);
    closePopover(false);
    chooser = openColumnsPopover({
      root,
      opener: columnsButton,
      choices: choices(),
      focusIn,
      onShow: (id, show) => {
        if (!show && sort?.id === id) sort = null;
        change(withHidden(view(), draw.columns, id, !show), 'update');
      },
      onMove: (id, direction) => change(withMoved(view(), draw.columns, id, direction), 'update'),
      onRename: (id, name) => {
        const column = draw.columns.find((c) => c.id === id);
        if (column === undefined) return;
        const next = withName(view(), column, name);
        if (next !== view()) change(next, 'update');
      },
      onDismiss: closeChooser,
    });
    columnsButton.setAttribute('aria-expanded', 'true');
  }

  function refreshPopover(): void {
    chooser?.update(choices());
    if (popover === null) return;
    const column = shown.find((c) => c.id === popover?.columnId);
    if (column === undefined) {
      const hadFocus = popover.hasFocus();
      closePopover(false);
      if (hadFocus) filter.focus(NO_SCROLL);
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

  /** Everything a row's node shows apart from its place: equal for two rows that draw the same. */
  function rowShows(index: number): string {
    const row = draw.rows[index] as TableRow;
    const cells = shownAt.map((c) => {
      const cell = row.cells[c];
      if (cell === undefined) return null;
      const title = cell.kind === 'time' && cell.time !== null ? cell.text : null;
      if (cell.state !== null) return [cell.kind, cell.state.shape, cell.state.tone, cell.state.word, cell.detail, title];
      return [cell.kind, texts[index]?.[c] ?? '', title];
    });
    return JSON.stringify([row.url !== null, cells]);
  }

  function buildRow(index: number): HTMLElement {
    const row = draw.rows[index] as TableRow;
    const node = el('div', row.url === null ? 'records-row' : 'records-row records-row-link');
    node.setAttribute('role', 'row');
    for (const c of shownAt) {
      const cell = row.cells[c];
      if (cell === undefined) continue;
      const node2 = el('div', `records-cell records-cell-${cell.kind}`);
      node2.setAttribute('role', 'gridcell');
      if (cell.state !== null) node2.append(stateNode(cell.state, cell.detail));
      else node2.textContent = texts[index]?.[c] ?? '';
      if (cell.kind === 'time' && cell.time !== null) node2.title = cell.text;
      node.append(node2);
    }
    return node;
  }

  /**
   * The node for the row at `position`: the one last painted for the same row when it still shows
   * the same, else a new one. Either way it is placed and marked for `position`.
   */
  function rowElement(position: number, painted: Map<string, { node: HTMLElement; shows: string }>): HTMLElement {
    const index = order[position] as number;
    const identity = draw.keys[index] ?? `#${index}`;
    const shows = rowShows(index);
    const last = rowNodes.get(identity);
    const node = last !== undefined && last.shows === shows ? last.node : buildRow(index);
    painted.set(identity, { node, shows });
    const rowIndex = String(position + 2);
    if (node.getAttribute('aria-rowindex') !== rowIndex) node.setAttribute('aria-rowindex', rowIndex);
    if (node.dataset.position !== String(position)) node.dataset.position = String(position);
    const tabIndex = position === active ? 0 : -1;
    if (node.tabIndex !== tabIndex) node.tabIndex = tabIndex;
    const top = `${position * ROW_HEIGHT}px`;
    if (node.style.top !== top) node.style.top = top;
    return node;
  }

  function paint(force: boolean): void {
    const [from, to] = visibleRange();
    const key = `${from}:${to}:${active}`;
    if (!force && key === painted) return;
    painted = key;
    const hadFocus = body.contains(document.activeElement);
    const positions: number[] = [];
    for (let p = from; p < to; p += 1) positions.push(p);
    if (order.length > 0 && !positions.includes(active)) {
      positions.push(active);
      positions.sort((a, b) => a - b);
    }
    const next = new Map<string, { node: HTMLElement; shows: string }>();
    const nodes = positions.map((position) => rowElement(position, next));
    rowNodes = next;
    place(nodes);
    if (!hadFocus) return;
    // With no row left to hold it, the focus goes to the free-text box, still inside the table.
    if (order.length > 0) focusActive();
    else filter.focus(NO_SCROLL);
  }

  /**
   * Puts `nodes` in the body, in their order, with the fewest moves. One row stays where it is and
   * the others are placed around it: the focused row, else the first row already there. A node that
   * moves loses the focus and the browser may scroll to it when it gets it back, so the focused row
   * never moves. An unchanged row keeps its node and its place, so a refresh that changes nothing
   * touches no row. New rows go in first and the rows that went come out last, so the body is never
   * empty.
   */
  function place(nodes: readonly HTMLElement[]): void {
    const keep = new Set<Element>(nodes);
    const neighbour = (node: Element, after: boolean): Element | null => {
      let at = after ? node.nextElementSibling : node.previousElementSibling;
      while (at !== null && !keep.has(at)) at = after ? at.nextElementSibling : at.previousElementSibling;
      return at;
    };
    const focused = document.activeElement;
    const anchor = nodes.findIndex((node) => node === focused && node.parentElement === body);
    const stays = anchor >= 0 ? anchor : nodes.findIndex((node) => node.parentElement === body);
    if (stays < 0) body.append(...nodes);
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
    for (const child of [...body.children]) if (!keep.has(child)) child.remove();
  }

  /** Focuses the active row, unless it has the focus already, without scrolling: the table keeps its scroll. */
  function focusActive(): void {
    const row = body.querySelector<HTMLElement>(`[data-position="${active}"]`);
    if (row !== null && row !== document.activeElement) row.focus(NO_SCROLL);
  }

  function ensureVisible(): void {
    const height = scroller.clientHeight;
    if (height === 0) return;
    const top = active * ROW_HEIGHT;
    const room = height - ROW_HEIGHT;
    if (top < scroller.scrollTop) scroller.scrollTop = top;
    else if (top + ROW_HEIGHT > scroller.scrollTop + room) {
      scroller.scrollTop = top + ROW_HEIGHT - room;
    }
  }

  function setActive(position: number, focus: boolean): void {
    if (order.length === 0) return;
    active = Math.min(order.length - 1, Math.max(0, position));
    activeKey = draw.keys[order[active] as number] ?? null;
    ensureVisible();
    paint(true);
    if (focus) focusActive();
  }

  /** `user` is a filter, sort or free-text change, which starts the list at the top; `update` is not. */
  function refresh(cause: 'user' | 'update'): void {
    const v = view();
    const { columns: cols, rows: all } = draw;
    if (sort !== null && !shown.some((column) => column.id === sort?.id)) sort = null;
    order = matchingRows({ columns: cols, rows: all, texts, view: v, query: filter.value });
    if (sort !== null) {
      const column = cols.findIndex((c) => c.id === sort?.id);
      const sign = sort.descending ? -1 : 1;
      order.sort(
        (a, b) =>
          sign *
          compareCells(
            (all[a] as TableRow).cells[column] as Cell,
            (all[b] as TableRow).cells[column] as Cell,
          ),
      );
    }
    for (const { column, node, mark, button } of headers) {
      const state = sort?.id === column.id ? (sort.descending ? 'descending' : 'ascending') : 'none';
      node.setAttribute('aria-sort', state);
      mark.textContent = state === 'ascending' ? '▲' : state === 'descending' ? '▼' : '';
      markFiltered(button, columnName(v, column), isFiltered(v, column));
    }
    const found =
      cause === 'update' && activeKey !== null
        ? order.findIndex((index) => draw.keys[index] === activeKey)
        : -1;
    active = found >= 0 ? found : Math.min(active, Math.max(0, order.length - 1));
    activeKey = draw.keys[order[active] as number] ?? null;
    body.style.height = `${order.length * ROW_HEIGHT}px`;
    grid.setAttribute('aria-rowcount', String(order.length + 1));
    count.textContent =
      order.length === all.length ? `${all.length} rows` : `${order.length} of ${all.length} rows`;
    empty.textContent = order.length > 0 ? '' : all.length === 0 ? 'No records' : 'No matching rows';
    empty.hidden = order.length > 0;
    clear.hidden = !anyFiltered(v, cols) && filter.value.trim() === '';
    if (cause === 'user') scroller.scrollTop = 0;
    refreshPopover();
    paint(true);
  }

  function open(position: number): void {
    const url = draw.rows[order[position] as number]?.url ?? null;
    if (url !== null) onOpen(url);
  }

  filter.addEventListener('input', () => refresh('user'));
  columnsButton.addEventListener('click', toggleChooser);
  clear.addEventListener('click', () => {
    const inside = root.contains(document.activeElement);
    filter.value = '';
    change(withoutFilters(view()));
    if (inside) filter.focus(NO_SCROLL);
  });
  scroller.addEventListener('scroll', () => paint(false));
  body.addEventListener('click', (event) => {
    const row = (event.target as Element).closest<HTMLElement>('[data-position]');
    if (row === null) return;
    const position = Number(row.dataset.position);
    setActive(position, true);
    open(position);
  });
  body.addEventListener('keydown', (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'c') {
      const cells = texts[order[active] as number];
      if (cells === undefined) return;
      event.preventDefault();
      const copied = shownAt.map((c) => cells[c] ?? '');
      navigator.clipboard?.writeText(copied.join('\t')).catch(() => undefined);
      return;
    }
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    switch (event.key) {
      case 'ArrowDown':
        setActive(active + 1, true);
        break;
      case 'ArrowUp':
        setActive(active - 1, true);
        break;
      case 'Home':
        setActive(0, true);
        break;
      case 'End':
        setActive(order.length - 1, true);
        break;
      case 'PageDown':
        setActive(active + pageSize(), true);
        break;
      case 'PageUp':
        setActive(active - pageSize(), true);
        break;
      case 'Enter':
        open(active);
        break;
      default:
        return;
    }
    event.preventDefault();
  });

  function update(next: TableDraw): void {
    if (disposed) return;
    draw = next;
    texts = textsOf(draw);
    layout();
    refresh('update');
  }

  const live: LiveTable = {
    root,
    get attached() {
      return root.isConnected;
    },
    update,
    setView: () => {
      layout();
      refresh('update');
    },
    dispose() {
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
