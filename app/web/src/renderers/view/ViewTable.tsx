import { useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { selectionReveal, type PendingReveal } from '../../model/panelView';
import type { SiteAccess } from '../../model/panelView';
import type { Column, TableRow } from '../../model/records';
import type { TableDraw, TableToolbarSlot } from '../../model/tableSession';
import type { RecordsTableFactory } from '../lazy';
import { cellPlace } from '../valuePlace';
import { resolvePointer } from './binder';
import type { BoundNode, BoundOn } from './binder';
import { createTypeAhead, matchesViewSelection, sameSelectionValue } from './collectionKeys';
import { drawPiece, isPiece, pieceKey, pieceText, syncPieceInteraction } from './pieces';
import type { PieceInteraction, PieceNode } from './pieces';
import { refreshViewTooltip, useViewTooltipOn } from './tooltip';
import {
  dispatchViewEvent, offersRowDetail, registerViewRows, updateViewVisibility, viewElementIsLive, ViewInteractionContext, ViewVisibilityContext,
} from './viewEvents';
import { ViewSitesContext } from './viewSites';
import type { ViewSites } from './viewSites';
import type { ViewVisibility, VisibilitySite } from './viewVisibility';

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

type ColumnPolicy = ReturnType<Presentation['column']>;

interface ProjectedRow {
  on?: BoundOn;
  pieces: readonly { key: string; piece: PieceNode }[];
}

interface Projection {
  draw: TableDraw;
  rows: ReadonlyMap<string, ProjectedRow>;
  textColumns: ReadonlySet<string>;
  policies: ReadonlyMap<string, ColumnPolicy>;
  key: string;
}

interface PendingInvalidations {
  removed: Set<string>;
  lostSort: Set<string>;
  lostFilter: Set<string>;
}

function rememberInvalidations(
  pending: PendingInvalidations | undefined,
  displayed: Projection,
  next: Projection,
): PendingInvalidations | undefined {
  for (const [id, policy] of displayed.policies) {
    const nextPolicy = next.policies.get(id);
    const removed = nextPolicy === undefined;
    const lostSort = !removed && policy.compare !== undefined && nextPolicy.compare === undefined;
    const lostFilter = !removed && policy.filterable && !nextPolicy.filterable;
    if (!removed && !lostSort && !lostFilter) continue;
    pending ??= { removed: new Set(), lostSort: new Set(), lostFilter: new Set() };
    if (removed) pending.removed.add(id);
    else {
      if (lostSort) pending.lostSort.add(id);
      if (lostFilter) pending.lostFilter.add(id);
    }
  }
  return pending;
}

function project(node: TableNode, records: readonly unknown[]): Projection {
  const columns = node.columns.map(({ label, filter, sort }, index) => ({
    native: { id: `view-column-${index}`, label, kind: 'text' } satisfies Column,
    filter,
    sort,
  }));
  const rows = node.rows.map(({ at, cells, on }) => {
    const sortKeys = columns.map(({ sort }) =>
      sort === undefined ? null : sortKey(resolvePointer(records, at + sort)),
    );
    const pieces = cells.map((piece) => {
      if (!isPiece(piece)) throw new Error('Expected a bound table piece');
      // A cell that starts to ask for a mark is drawn again, with its place.
      return { key: piece.mark === undefined ? pieceKey(piece) : `mark:${pieceKey(piece)}`, piece };
    });
    const native: TableRow = {
      url: null,
      cells: pieces.map(({ piece }) => (
        { kind: 'text', text: pieceText(piece), time: null, state: null, detail: '' }
      )),
    };
    return { at, native, sortKeys, pieces, on };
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
    rows: new Map(rows.map((row) => [row.at, row])),
    textColumns: new Set(columns
      .filter((_, index) => rows[0]?.pieces[index]?.piece.node === 'text')
      .map(({ native }) => native.id)),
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

/**
 * Where a table keeps how it was left. Inside a row of the list that draws the panel's records that
 * is by the row's key, where it has one, so rows added above don't hand it to another row.
 */
function sitePath(path: string, { root, sites }: { root: string | null; sites: ViewSites }): string {
  const rows = `${root}/items/`;
  if (root === null || !path.startsWith(rows)) return path;
  const end = path.indexOf('/', rows.length);
  if (end === -1) return path;
  const key = sites.keyAt(`/${path.slice(rows.length, end)}`);
  // Quoted, so a key is never taken for a position.
  return key === null ? path : `${rows}${JSON.stringify(key)}${path.slice(end)}`;
}

export function ViewTable({ node, path = '', records, factory, pageEnd }: {
  node: TableNode;
  /** The table's node path in the View, which names what the panel keeps for it. */
  path?: string;
  records: readonly unknown[];
  factory: RecordsTableFactory | null;
  pageEnd?: ReactNode;
}) {
  const interaction = useContext(ViewInteractionContext);
  const context = useContext(ViewSitesContext);
  // Read once, when the table is drawn: it keeps the memory and slot it was drawn with.
  const kept = useRef<{ memory?: SiteAccess; status?: TableToolbarSlot }>({});
  // Another record can take this row in place, as a snapshot's next page does: its table is another one.
  const memoryPath = context === undefined ? path : sitePath(path, context);
  const memory = context?.sites.site(memoryPath);
  const status = context?.root === path ? context.sites.status : undefined;
  kept.current = { ...(memory === undefined ? {} : { memory }), ...(status === undefined ? {} : { status }) };
  const contextRef = useRef(context);
  contextRef.current = context;
  const drawnTable = useRef<ReturnType<RecordsTableFactory>['live'] | null>(null);
  /** The sites object the drawn table last took its state from. */
  const seeded = useRef(context?.sites);
  const visibility = useContext(ViewVisibilityContext);
  const hooked = interaction !== undefined;
  const hostRef = useRef<HTMLDivElement>(null);
  const [scroller, setScroller] = useState<HTMLElement | null>(null);
  useViewTooltipOn(hostRef, () => node.tooltip ?? '');
  const projection = useMemo(() => project(node, records), [node, records]);
  const snapshot = useMemo(
    () => ({ projection, records, interaction, visibility }), [projection, records, interaction, visibility],
  );
  const pending = useRef(snapshot);
  const sync = useRef<((repaint: boolean) => void) | null>(null);

  // A replaced sites object brings stored state that arrived late. The table takes it before any
  // other effect lays it out, or it would write what it shows over it.
  useLayoutEffect(() => {
    if (seeded.current === context?.sites) return;
    seeded.current = context?.sites;
    drawnTable.current?.reseed();
  });

  useLayoutEffect(() => {
    pending.current = snapshot;
    sync.current?.(false);
  }, [snapshot]);

  useLayoutEffect(() => {
    const host = hostRef.current;
    if (host === null || factory === null) return;
    const disclosures = enclosingDisclosures(host);
    let table: ReturnType<RecordsTableFactory> | null = null;
    // Comparators and drawing descriptors stay with the native rows; gestures can advance
    // independently when a commit changes only action arguments or selection.
    let displayed: Projection | null = null;
    let committed: typeof snapshot | null = null;
    let invalidations: PendingInvalidations | undefined;
    let waitingForLayout = false;
    let siteAccess: SiteAccess | undefined;
    // A new selection, to reveal once a page brings its row. A newer draw forgets it.
    let owed: PendingReveal = { wanted: false, fresh: false };
    let disposed = false;
    let visibilityObserver: MutationObserver | null = null;
    const hasGeometry = () => disclosures.every((details) => details.open)
      && host.clientWidth > 0 && host.clientHeight > 0;
    const typeAhead = createTypeAhead();
    // Each drawn cell piece until the table drops its row: then its tooltip site retires. A native
    // scroll repaints the window without an update, so every draw queues a sweep that runs once the
    // paint is done, and so does every scroll inside the table, for a paint that only removes rows.
    // That keeps this to the cells in the window.
    const drawn = new Map<HTMLElement, () => void>();
    let sweeping = false;
    const retireDropped = (all: boolean) => {
      for (const [element, retire] of drawn) {
        if (!all && element.isConnected) continue;
        drawn.delete(element);
        retire();
      }
    };
    const sweep = () => {
      if (sweeping) return;
      sweeping = true;
      queueMicrotask(() => {
        sweeping = false;
        retireDropped(false);
      });
    };
    // Capture runs before the scroller's own listener paints, so sweep after this event's dispatch.
    let afterScroll: ReturnType<typeof setTimeout> | undefined;
    const onScroll = () => {
      afterScroll ??= setTimeout(() => {
        afterScroll = undefined;
        sweep();
      }, 0);
    };
    host.addEventListener('scroll', onScroll, { capture: true, passive: true });

    const visibleRows = new Map<string, { row: VisibilitySite; cells: Map<number, VisibilitySite> }>();
    let visibility: ViewVisibility | undefined;
    function retireRow(id: string) {
      const sites = visibleRows.get(id);
      if (sites === undefined) return;
      sites.row.dispose();
      for (const cell of sites.cells.values()) cell.dispose();
      visibleRows.delete(id);
    }
    function bindRow(id: string, element: HTMLElement, shownAt: readonly number[]) {
      // As on a list's rows: which record this is, for what is told of it outside the View.
      element.dataset.viewAt = id;
      if (committed === null || visibility === undefined) return;
      const row = committed.projection.rows.get(id);
      if (row === undefined) return;
      const binding = resolvePointer(committed.records, id);
      let sites = visibleRows.get(id);
      if (sites === undefined) {
        sites = { row: visibility.site(), cells: new Map() };
        visibleRows.set(id, sites);
      }
      updateViewVisibility(sites.row, element, row.on, committed.interaction, binding);
      for (const [column, site] of sites.cells) {
        if (!shownAt.includes(column)) {
          site.dispose();
          sites.cells.delete(column);
        }
      }
      for (const [i, column] of shownAt.entries()) {
        const piece = row.pieces[column]?.piece;
        const target = element.children[i]?.firstElementChild ?? null;
        const on = piece !== undefined && piece.node !== 'link' ? piece.on : undefined;
        let site = sites.cells.get(column);
        if (on?.appear !== undefined || on?.disappear !== undefined) {
          if (site === undefined) {
            site = visibility.site();
            sites.cells.set(column, site);
          }
        }
        updateViewVisibility(site, target, on, committed.interaction, binding);
      }
    }

    const presentation: Presentation = {
      cell: ({ rowId, columnIndex }) => {
        const cell = displayed?.rows.get(rowId)?.pieces[columnIndex];
        if (cell === undefined) return undefined;
        const { key, piece } = cell;
        // The key leaves tooltips out, so a tooltip-only change keeps the row and reads the latest here.
        const latest = () => committed?.projection.rows.get(rowId)?.pieces[columnIndex]?.piece;
        const draw = (owner: Document, adapter?: PieceInteraction) => {
          const { element, retire } = drawPiece(owner, piece, adapter, { latest, cell: true });
          drawn.set(element, retire);
          sweep();
          return element;
        };
        const place = piece.mark === undefined ? {} : { place: cellPlace(path, columnIndex) };
        if (!hooked) return { key, ...place, draw: (owner) => draw(owner) };
        const current = () => {
          const interaction = committed?.interaction;
          const piece = latest();
          return interaction !== undefined && piece !== undefined ? { piece, interaction } : undefined;
        };
        return {
          key,
          ...place,
          draw: (owner, defer) => draw(owner, { current, defer }),
          sync: (element) => syncPieceInteraction(element, current()),
        };
      },
      column: ({ id }) => displayed?.policies.get(id) ?? { filterable: false },
      collection: hooked ? {
        enabled: () => !disposed && !waitingForLayout && hasGeometry() && viewElementIsLive(host)
          && committed?.interaction?.enabled() === true,
        focusBeforeDetail: ({ rowId }) => {
          const snapshot = committed;
          if (!offersRowDetail(snapshot?.interaction, snapshot?.projection.rows.get(rowId)?.on, rowId)) return undefined;
          return () => committed?.records === snapshot?.records;
        },
        pointer: ({ rowId }, event, element) =>
          dispatchViewEvent(committed?.interaction, committed?.projection.rows.get(rowId)?.on, event, 'authored',
            element === undefined ? undefined : { at: rowId, element, record: resolvePointer(committed?.records, rowId) }),
        key: ({ rowId }, event, intent, element) =>
          dispatchViewEvent(committed?.interaction, committed?.projection.rows.get(rowId)?.on, event, intent,
            element === undefined ? undefined : { at: rowId, element, record: resolvePointer(committed?.records, rowId) }),
        textColumn: (shown) => shown.find(({ id }) => displayed?.textColumns.has(id))?.id,
        matchesSelection: ({ rowId }) => committed !== null &&
          matchesViewSelection(committed.records, committed.interaction?.selection, rowId),
        selectionShown: () => { owed = { wanted: false, fresh: false }; },
        typeAhead,
        rowPainted: bindRow,
        rowRetired: retireRow,
      } : undefined,
    };

    const update = (repaint: boolean) => {
      if (disposed) return;
      const snapshot = pending.current;
      const next = snapshot.projection;
      if (visibility !== snapshot.visibility) {
        for (const id of visibleRows.keys()) retireRow(id);
        visibility = snapshot.visibility;
      }
      const hidden = hooked && !viewElementIsLive(host);
      if (hidden && visibilityObserver === null) {
        // A reveal can leave the host's box unchanged. Watch only its visibility inputs
        // while a draw is staged; disclosure and size changes have their own listeners.
        visibilityObserver = new MutationObserver(() => update(true));
        for (let element: Element | null = host; element !== null; element = element.parentElement) {
          visibilityObserver.observe(element, {
            attributes: true, attributeFilter: ['class', 'style', 'hidden', 'inert'],
          });
        }
      } else if (!hidden && visibilityObserver !== null) {
        visibilityObserver.disconnect();
        visibilityObserver = null;
      }
      if (!hasGeometry() || hidden) {
        waitingForLayout = true;
        if (!repaint && displayed !== null) {
          // Keep only state retirements from hidden commits, not their clock or data projections.
          invalidations = rememberInvalidations(invalidations, displayed, next);
        }
        return;
      }

      const previous = committed;
      const before = previous?.interaction?.selection;
      const selection = snapshot.interaction?.selection;
      const dataReplaced = previous?.records !== snapshot.records;
      const reveal = hooked && (waitingForLayout || before?.pointer !== selection?.pointer
        || !sameSelectionValue(before?.held, selection?.held)
        || (selection?.held !== undefined && dataReplaced && !sameSelectionValue(previous?.records, snapshot.records)));
      // Read before the table is touched: laying it out can bring it back.
      const returning = siteAccess?.returning() === true;
      const returned = siteAccess?.returned() === true;
      const appeared = !sameSelectionValue(before?.held, selection?.held);
      const resent = selection?.resent === true;
      const chosen = appeared && !resent && before !== undefined && selection?.held !== undefined;
      const { quiet, ...rule } = selectionReveal(owed, {
        returning, returned, appeared, chosen, resent, shownAgain: waitingForLayout,
      });
      owed = rule;
      waitingForLayout = false;
      if (dataReplaced) typeAhead.reset();
      committed = snapshot;
      if (table === null) {
        displayed = next;
        const { columns, rows, keys, nowMs } = next.draw;
        siteAccess = kept.current.memory;
        table = factory(columns, rows, {
          keys, nowMs, presentation, onOpen: () => {}, ...kept.current,
          rowKey: (rowId) => {
            const current = contextRef.current;
            return current?.root === path ? current.sites.keyAt(rowId) : null;
          },
        });
        host.append(table.root);
        drawnTable.current = table.live;
        seeded.current = contextRef.current?.sites;
        // In the commit that draws it, before the frame is painted: where the last draw was read.
        table.live.settle();
        setScroller(table.live.scroller);
        table.live.setView();
      } else if (invalidations !== undefined || displayed?.key !== next.key) {
        const retired = invalidations;
        invalidations = undefined;
        displayed = next;
        table.live.update(next.draw, retired, quiet);
        if ((reveal || owed.wanted) && table.live.syncSelection(true, quiet, owed.fresh)) owed = { wanted: false, fresh: false };
      } else {
        if (repaint) table.live.setView(undefined, quiet);
        if (hooked && (reveal || owed.wanted || (!repaint && snapshot !== previous))
          && table.live.syncSelection(reveal || owed.wanted, quiet, owed.fresh)) owed = { wanted: false, fresh: false };
      }
      retireDropped(false);
      refreshViewTooltip(host);
    };

    const onSizeOrToggle = () => update(true);
    const observer = new ResizeObserver(onSizeOrToggle);
    observer.observe(host);
    disclosures.forEach((details) => details.addEventListener('toggle', onSizeOrToggle));
    sync.current = update;
    update(false);
    const unregister = registerViewRows(host, {
      key: `table:${path}`,
      restore(held, current) {
        if (!current()) return false;
        update(true);
        const selection = committed?.interaction?.selection;
        if (selection === undefined || !current()) return false;
        return table?.live.focusCollectionRow((rowId) => committed !== null && /^\/\d+$/.test(rowId)
          && matchesViewSelection(committed.records, { ...selection, held }, rowId)) ?? false;
      },
      focusControl: () => table?.live.focusCollectionControl() === true,
    });
    return () => {
      unregister();
      disposed = true;
      observer.disconnect();
      visibilityObserver?.disconnect();
      disclosures.forEach((details) => details.removeEventListener('toggle', onSizeOrToggle));
      host.removeEventListener('scroll', onScroll, { capture: true });
      if (afterScroll !== undefined) clearTimeout(afterScroll);
      sync.current = null;
      displayed = null;
      committed = null;
      table?.live.dispose();
      table?.root.remove();
      table = null;
      drawnTable.current = null;
      setScroller(null);
      retireDropped(true);
    };
  }, [factory, hooked, path, memoryPath]);

  return (
    <div className="combine-view__table" data-testid="view-table" data-view-rows="" ref={hostRef}>
      {factory === null && <p role="status">Loading table…</p>}
      {pageEnd != null && scroller !== null && createPortal(pageEnd, scroller)}
    </div>
  );
}
