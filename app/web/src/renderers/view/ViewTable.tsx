import { useLayoutEffect, useMemo, useRef } from 'react';
import type { Column, TableRow } from '../../model/records';
import type { TableDraw } from '../../model/tableSession';
import type { RecordsTableFactory } from '../lazy';
import { resolvePointer } from './binder';
import type { BoundNode } from './binder';
import { drawPiece, isPiece, pieceKey, pieceText } from './pieces';

type TableNode = Extract<BoundNode, { node: 'table' }>;
type Presentation = Parameters<RecordsTableFactory>[2]['presentation'];
type SortKey =
  | [rank: 0 | 1, value: number]
  | [rank: 2 | 3 | 4, value: string]
  | null;

function sortKey(value: unknown): SortKey {
  if (value === null) return null;
  switch (typeof value) {
    case 'boolean': return [0, Number(value)];
    case 'number': return Number.isFinite(value) ? [1, value] : null;
    case 'string': return [2, value];
    case 'object': return [Array.isArray(value) ? 3 : 4, JSON.stringify(value)];
    default: return null;
  }
}

function compareKeys(left: SortKey, right: SortKey, descending: boolean): number {
  if (left === null) return right === null ? 0 : 1;
  if (right === null) return -1;
  const order = left[0] - right[0] || (left[1] < right[1] ? -1 : left[1] > right[1] ? 1 : 0);
  return descending && order !== 0 ? -order : order;
}

type ProjectedCell = NonNullable<ReturnType<Presentation['cell']>>;
type ColumnPolicy = ReturnType<Presentation['column']>;

interface Projection {
  draw: TableDraw;
  cells: ReadonlyMap<string, readonly ProjectedCell[]>;
  policies: ReadonlyMap<string, ColumnPolicy>;
  key: string;
}

interface Invalidations {
  minColumnCount: number;
  filters: Set<string>;
  sorts: Set<string>;
}

function rememberInvalidations(pending: Invalidations, displayed: Projection, next: Projection): void {
  // Column IDs are ordinals, so a removal can only cut off a suffix.
  pending.minColumnCount = Math.min(pending.minColumnCount, next.draw.columns.length);
  for (const [id, policy] of displayed.policies) {
    const nextPolicy = next.policies.get(id);
    if (nextPolicy === undefined) continue;
    if (policy.filterable && !nextPolicy.filterable) pending.filters.add(id);
    if (policy.compare !== undefined && nextPolicy.compare === undefined) pending.sorts.add(id);
  }
}

/** The final draw handles losses still visible in it. Give records one pass for restored losses. */
function retireRestoredState(displayed: Projection, next: Projection, pending: Invalidations): Projection | null {
  const previous = displayed.draw.columns;
  const columns = next.draw.columns.length > pending.minColumnCount && previous.length > pending.minColumnCount
    ? previous.slice(0, pending.minColumnCount)
    : previous;
  let policies: Map<string, ColumnPolicy> | undefined;
  for (const { id } of columns) {
    const current = displayed.policies.get(id);
    const restored = next.policies.get(id);
    if (current === undefined || restored === undefined) continue;
    const dropFilter = restored.filterable && pending.filters.has(id);
    const dropSort = restored.compare !== undefined && pending.sorts.has(id);
    if (dropFilter || dropSort) {
      (policies ??= new Map(displayed.policies)).set(id, {
        filterable: !dropFilter && current.filterable,
        compare: dropSort ? undefined : current.compare,
      });
    }
  }
  if (columns === previous && policies === undefined) return null;
  return {
    ...displayed,
    draw: { ...displayed.draw, columns },
    policies: policies ?? displayed.policies,
  };
}

function project(node: TableNode, records: readonly unknown[]): Projection {
  const columns = node.columns.map(({ label, filter, sort }, index) => ({
    native: { id: `view-column-${index}`, label, kind: 'text' } satisfies Column,
    filter,
    sort,
  }));
  const rows = node.rows.map(({ at, cells }) => {
    const sortKeys = columns.map(({ sort }) =>
      sort === undefined ? null : sortKey(resolvePointer(records, at + sort)),
    );
    const pieces: ProjectedCell[] = [];
    const native: TableRow = {
      url: null,
      cells: cells.map((piece) => {
        if (!isPiece(piece)) throw new Error('Expected a bound table piece');
        pieces.push({ key: pieceKey(piece), draw: (owner) => drawPiece(owner, piece) });
        return { kind: 'text', text: pieceText(piece), time: null, state: null, detail: '' };
      }),
    };
    return { at, native, sortKeys, pieces };
  });
  const orderKeys = new Map(rows.map(({ native, sortKeys }) => [native, sortKeys]));
  const policies = new Map(columns.map(({ native, filter, sort }, index): [string, ColumnPolicy] => [
    native.id,
    {
      filterable: filter,
      compare: sort === undefined ? undefined : (left, right, descending) => compareKeys(
        orderKeys.get(left)?.[index] ?? null, orderKeys.get(right)?.[index] ?? null, descending,
      ),
    },
  ]));
  return {
    draw: {
      columns: columns.map(({ native }) => native),
      rows: rows.map(({ native }) => native),
      keys: rows.map(({ at }) => at),
      nowMs: 0,
    },
    cells: new Map(rows.map(({ at, pieces }) => [at, pieces])),
    policies,
    key: JSON.stringify([
      columns.map(({ native, filter, sort }) => [native.label, filter, sort !== undefined]),
      rows.map(({ at, pieces, sortKeys }) => [at, pieces.map(({ key }) => key), sortKeys]),
    ]),
  };
}

function enclosingDisclosures(host: HTMLElement): HTMLDetailsElement[] {
  const disclosures: HTMLDetailsElement[] = [];
  let parent = host.closest('details');
  while (parent !== null) {
    disclosures.push(parent);
    parent = parent.parentElement?.closest('details') ?? null;
  }
  return disclosures;
}

export function ViewTable({ node, records, factory }: {
  node: TableNode;
  records: readonly unknown[];
  factory: RecordsTableFactory | null;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const pending = useRef<Projection | null>(null);
  const sync = useRef<((repaint: boolean) => void) | null>(null);
  const projection = useMemo(() => project(node, records), [node, records]);

  useLayoutEffect(() => {
    pending.current = projection;
    sync.current?.(false);
  }, [projection]);

  useLayoutEffect(() => {
    const host = hostRef.current;
    if (host === null || factory === null) return;
    const disclosures = enclosingDisclosures(host);
    let table: ReturnType<RecordsTableFactory> | null = null;
    let displayed: Projection | null = null;
    let invalidations: Invalidations | null = null;
    let disposed = false;
    const presentation: Presentation = {
      cell: ({ rowId, columnIndex }) => displayed?.cells.get(rowId)?.[columnIndex],
      column: ({ id }) => displayed?.policies.get(id) ?? { filterable: false },
    };

    const update = (repaint: boolean) => {
      const next = pending.current;
      if (disposed || next === null) return;
      if (disclosures.some((details) => !details.open) || host.clientWidth <= 0 || host.clientHeight <= 0) {
        if (!repaint && displayed !== null) {
          // Keep only state retirements from hidden commits, not their clock or data projections.
          invalidations ??= {
            minColumnCount: displayed.draw.columns.length,
            filters: new Set(),
            sorts: new Set(),
          };
          rememberInvalidations(invalidations, displayed, next);
        }
        return;
      }

      if (table === null) {
        displayed = next;
        const { columns, rows, keys, nowMs } = next.draw;
        table = factory(columns, rows, { keys, nowMs, presentation, onOpen: () => {} });
        host.append(table.root);
        table.live.setView();
      } else if (displayed !== null) {
        const retired = invalidations === null ? null : retireRestoredState(displayed, next, invalidations);
        invalidations = null;
        if (retired !== null) {
          displayed = retired;
          table.live.update(retired.draw);
        }
        if (retired !== null || displayed.key !== next.key) {
          displayed = next;
          table.live.update(next.draw);
        } else if (repaint) {
          table.live.setView();
        }
      }
    };

    const onSizeOrToggle = () => update(true);
    const observer = new ResizeObserver(onSizeOrToggle);
    observer.observe(host);
    disclosures.forEach((details) => details.addEventListener('toggle', onSizeOrToggle));
    sync.current = update;
    update(false);
    return () => {
      disposed = true;
      observer.disconnect();
      disclosures.forEach((details) => details.removeEventListener('toggle', onSizeOrToggle));
      sync.current = null;
      displayed = null;
      table?.live.dispose();
      table?.root.remove();
      table = null;
    };
  }, [factory]);

  return (
    <div className="combine-view__table" data-testid="view-table" ref={hostRef}>
      {factory === null && <p role="status">Loading table…</p>}
    </div>
  );
}
