import { displayCell } from '../../model/records';
import type { Cell, Column, TableRow } from '../../model/records';
import type { TableDraw, TableHandle, TableSession } from '../../model/tableSession';
import {
  anyFiltered,
  compareCells,
  emptyTableView,
  isFiltered,
  matchingRows,
  shownText,
  valueList,
  withContains,
  withValueToggled,
  withoutFilter,
  withoutFilters,
} from '../../model/tableView';
import type { TableViewState } from '../../model/tableView';
import { FILTER_BUTTON_CLASS, filterButton, markFiltered } from './columns';
import { el, stateNode } from './dom';
import { openFilterPopover } from './popover';
import type { FilterData, FilterPopover } from './popover';

export const ROW_HEIGHT = 28;
export const OVERSCAN = 10;
/** Rows drawn when the table has no height yet, such as in a hidden panel. */
export const UNMEASURED_ROWS = 40;
const UNMEASURED_PAGE = 10;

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
}

function sameIds(a: readonly Column[], b: readonly Column[]): boolean {
  return a.length === b.length && a.every((column, i) => column.id === b[i]?.id);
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
  root.style.setProperty('--records-columns', String(columns.length));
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
  const count = el('span', 'records-count');
  count.setAttribute('role', 'status');
  toolbar.append(filter, clear, count);

  const scroller = el('div', 'records-scroller');
  const grid = el('div', 'records-grid');
  grid.setAttribute('role', 'grid');
  grid.setAttribute('aria-colcount', String(columns.length));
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
  let disposed = false;

  function focusById(container: Element, id: string): void {
    for (const node of container.querySelectorAll<HTMLElement>('[data-focus-id]')) {
      if (node.getAttribute('data-focus-id') === id) {
        node.focus();
        return;
      }
    }
  }

  function cycle(column: Column): void {
    if (sort?.id !== column.id) sort = { id: column.id, descending: false };
    else sort = sort.descending ? null : { id: column.id, descending: true };
    refresh('user');
  }

  function change(next: TableViewState): void {
    if (session !== undefined) session.change(next, draw.columns);
    else ownView = next;
    refresh('user');
  }

  function buildHeaders(): void {
    const focused = head.contains(document.activeElement)
      ? (document.activeElement as HTMLElement).getAttribute('data-focus-id')
      : null;
    headers = draw.columns.map((column) => {
      const node = el('div', 'records-header');
      node.setAttribute('role', 'columnheader');
      node.setAttribute('aria-sort', 'none');
      node.tabIndex = 0;
      node.dataset.focusId = `sort:${column.id}`;
      const mark = el('span', 'records-sort');
      const button = filterButton(column, false);
      node.append(el('span', 'records-header-label', column.label), mark, button);
      node.addEventListener('click', (event) => {
        if ((event.target as Element).closest(`.${FILTER_BUTTON_CLASS}`) !== null) return;
        cycle(column);
      });
      node.addEventListener('keydown', (event) => {
        if (event.target !== node || (event.key !== 'Enter' && event.key !== ' ')) return;
        event.preventDefault();
        cycle(column);
      });
      button.addEventListener('click', () => togglePopover(column.id));
      return { column, node, mark, button };
    });
    head.replaceChildren(...headers.map((header) => header.node));
    const open = headers.find((header) => header.column.id === popover?.columnId);
    if (open !== undefined) {
      popover?.setOpener(open.button);
      open.button.setAttribute('aria-expanded', 'true');
    }
    if (focused !== null) focusById(head, focused);
  }

  function popoverData(column: Column): FilterData {
    const v = view();
    const list = valueList({ columns: draw.columns, rows: draw.rows, texts, view: v, query: filter.value }, column);
    const contains = Object.hasOwn(v.filters, column.id) ? (v.filters[column.id]?.contains ?? '') : '';
    return { list, contains };
  }

  function closePopover(restoreFocus: boolean): void {
    const closing = popover;
    if (closing === null) return;
    popover = null;
    const header = headers.find((h) => h.column.id === closing.columnId);
    header?.button.setAttribute('aria-expanded', 'false');
    closing.dispose();
    if (restoreFocus) header?.button.focus();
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

  function refreshPopover(): void {
    if (popover === null) return;
    const column = draw.columns.find((c) => c.id === popover?.columnId);
    if (column === undefined) {
      const hadFocus = popover.hasFocus();
      closePopover(false);
      if (hadFocus) filter.focus();
      return;
    }
    popover.update(popoverData(column));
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

  function rowElement(position: number): HTMLElement {
    const index = order[position] as number;
    const row = draw.rows[index] as TableRow;
    const node = el('div', row.url === null ? 'records-row' : 'records-row records-row-link');
    node.setAttribute('role', 'row');
    node.setAttribute('aria-rowindex', String(position + 2));
    node.dataset.position = String(position);
    node.tabIndex = position === active ? 0 : -1;
    node.style.top = `${position * ROW_HEIGHT}px`;
    row.cells.forEach((cell, c) => {
      const node2 = el('div', `records-cell records-cell-${cell.kind}`);
      node2.setAttribute('role', 'gridcell');
      if (cell.state !== null) node2.append(stateNode(cell.state, cell.detail));
      else node2.textContent = texts[index]?.[c] ?? '';
      if (cell.kind === 'time' && cell.time !== null) node2.title = cell.text;
      node.append(node2);
    });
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
    body.replaceChildren(...positions.map(rowElement));
    if (hadFocus) focusActive();
  }

  function focusActive(): void {
    body.querySelector<HTMLElement>(`[data-position="${active}"]`)?.focus();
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
    if (sort !== null && !cols.some((column) => column.id === sort?.id)) sort = null;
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
      markFiltered(button, column, isFiltered(v, column));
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
  clear.addEventListener('click', () => {
    const inside = root.contains(document.activeElement);
    filter.value = '';
    change(withoutFilters(view()));
    if (inside) filter.focus();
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
      navigator.clipboard?.writeText(cells.join('\t')).catch(() => undefined);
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
    const rebuild = !sameIds(draw.columns, next.columns);
    draw = next;
    texts = textsOf(draw);
    root.style.setProperty('--records-columns', String(next.columns.length));
    grid.setAttribute('aria-colcount', String(next.columns.length));
    if (rebuild) buildHeaders();
    else {
      headers.forEach((header, i) => {
        header.column = next.columns[i] as Column;
        const label = header.node.firstElementChild;
        if (label !== null) label.textContent = displayCell(header.column.label);
      });
    }
    refresh('update');
  }

  const live: LiveTable = {
    root,
    get attached() {
      return root.isConnected;
    },
    update,
    setView: () => refresh('update'),
    dispose() {
      closePopover(false);
      disposed = true;
    },
  };
  buildHeaders();
  refresh('user');
  session?.drawn(live, draw);
  return live;
}
