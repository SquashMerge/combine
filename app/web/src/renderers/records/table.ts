import { agoText } from '../../model/records';
import type { Cell, Column, TableRow } from '../../model/records';
import { el, stateNode } from './dom';

export const ROW_HEIGHT = 28;
export const OVERSCAN = 10;
/** Rows drawn when the table has no height yet, such as in a hidden panel. */
export const UNMEASURED_ROWS = 40;
const UNMEASURED_PAGE = 10;

interface TableOptions {
  onOpen: (url: string) => void;
  nowMs: number;
}

interface Sort {
  column: number;
  descending: boolean;
}

/** A time cell says how long ago at draw; every other cell says what it holds. */
function shownText(cell: Cell, nowMs: number): string {
  return cell.kind === 'time' && cell.time !== null ? agoText(cell.time, nowMs) : cell.text;
}

function compareCells(a: Cell, b: Cell): number {
  if (a.kind === 'time' || a.kind === 'number') {
    const left = a.kind === 'time' ? a.time : Number.parseFloat(a.text);
    const right = b.kind === 'time' ? b.time : Number.parseFloat(b.text);
    const leftOk = left !== null && !Number.isNaN(left);
    const rightOk = right !== null && !Number.isNaN(right);
    if (leftOk && rightOk) return left - right;
    if (leftOk !== rightOk) return leftOk ? -1 : 1;
  }
  return a.text.localeCompare(b.text, undefined, { numeric: true, sensitivity: 'base' });
}

/** A sortable, filterable, keyboard-navigable grid that draws only the rows in view. */
export function drawTable(
  columns: readonly Column[],
  rows: readonly TableRow[],
  { onOpen, nowMs }: TableOptions,
): HTMLElement {
  const texts = rows.map((row) => row.cells.map((cell) => shownText(cell, nowMs)));
  const haystacks = texts.map((cells) => cells.join('\n').toLowerCase());

  const root = el('div', 'records-table');
  root.style.setProperty('--records-columns', String(columns.length));
  const toolbar = el('div', 'records-toolbar');
  const filter = el('input', 'records-filter');
  filter.type = 'search';
  filter.placeholder = 'Filter';
  filter.setAttribute('aria-label', 'Filter rows');
  const count = el('span', 'records-count');
  count.setAttribute('role', 'status');
  toolbar.append(filter, count);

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
  let painted = '';

  const headers = columns.map((column, index) => {
    const header = el('div', 'records-header');
    header.setAttribute('role', 'columnheader');
    header.setAttribute('aria-sort', 'none');
    header.tabIndex = 0;
    header.append(el('span', 'records-header-label', column.label), el('span', 'records-sort'));
    const cycle = (): void => {
      if (sort?.column !== index) sort = { column: index, descending: false };
      else sort = sort.descending ? null : { column: index, descending: true };
      refresh();
    };
    header.addEventListener('click', cycle);
    header.addEventListener('keydown', (event) => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      event.preventDefault();
      cycle();
    });
    head.append(header);
    return header;
  });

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
    const row = rows[index] as TableRow;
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
    ensureVisible();
    paint(true);
    if (focus) focusActive();
  }

  function refresh(): void {
    const query = filter.value.trim().toLowerCase();
    order = rows.flatMap((_, i) => (query === '' || haystacks[i]?.includes(query) ? [i] : []));
    if (sort !== null) {
      const { column, descending } = sort;
      const sign = descending ? -1 : 1;
      order.sort(
        (a, b) =>
          sign *
          compareCells(
            (rows[a] as TableRow).cells[column] as Cell,
            (rows[b] as TableRow).cells[column] as Cell,
          ),
      );
    }
    headers.forEach((header, index) => {
      const mark = sort?.column === index ? (sort.descending ? 'descending' : 'ascending') : 'none';
      header.setAttribute('aria-sort', mark);
      (header.lastElementChild as HTMLElement).textContent =
        mark === 'ascending' ? '▲' : mark === 'descending' ? '▼' : '';
    });
    active = Math.min(active, Math.max(0, order.length - 1));
    body.style.height = `${order.length * ROW_HEIGHT}px`;
    grid.setAttribute('aria-rowcount', String(order.length + 1));
    count.textContent =
      order.length === rows.length
        ? `${rows.length} rows`
        : `${order.length} of ${rows.length} rows`;
    empty.textContent = order.length > 0 ? '' : rows.length === 0 ? 'No records' : 'No matching rows';
    empty.hidden = order.length > 0;
    scroller.scrollTop = 0;
    paint(true);
  }

  function open(position: number): void {
    const url = rows[order[position] as number]?.url ?? null;
    if (url !== null) onOpen(url);
  }

  filter.addEventListener('input', refresh);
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

  refresh();
  return root;
}
