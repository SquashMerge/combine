import { useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { ReactElement, ReactNode } from 'react';
import { resolvePointer } from './binder';
import type { BoundItem, BoundNode } from './binder';
import { createTypeAhead, firstCollectionText, matchesViewSelection, sameSelectionValue } from './collectionKeys';
import { isPiece, pieceKey } from './pieces';
import { resolveAnchor } from './rowAnchors';
import type { RowAnchorAccess } from './rowAnchors';
import { useViewTooltipOn } from './tooltip';
import {
  claimViewEvent, dispatchViewEvent, offersRowDetail, plainViewKey, registerViewRows, updateViewVisibility, useViewBoundary, useViewEvents,
  useVisibilitySite, viewElementIsLive, viewPointerTrigger, ViewBindingContext, ViewInteractionContext,
} from './viewEvents';
import type { SelectionValue } from './viewInteraction';

const ESTIMATE = 28;
const OVERSCAN = 10;
const UNMEASURED_ROWS = 40;
const NO_SCROLL = { preventScroll: true };

/** Geometry follows what can change the displayed item, never a URL or action argument. */
function shows(node: BoundNode): unknown {
  if (isPiece(node)) return pieceKey(node);
  switch (node.node) {
    case 'stack':
    case 'row': return [node.node, node.children.map(shows)];
    case 'section': return [node.node, node.title, node.collapsible, node.children.map(shows)];
    case 'fields': return [node.node, node.fields.map(({ label, value }) => [label, shows(value)])];
    case 'list': return [node.node, node.items.map(({ item }) => shows(item))];
    case 'table': return [node.node, node.columns.map(({ label }) => label),
      node.rows.map(({ cells }) => cells.map(shows))];
    case 'diff': return ['diff', node.patch, node.truncated === true];
    default: return [node.node, node.text];
  }
}

function lowerBound(offsets: readonly number[], value: number): number {
  let left = 0;
  let right = offsets.length;
  while (left < right) {
    const middle = Math.floor((left + right) / 2);
    if (offsets[middle]! < value) left = middle + 1;
    else right = middle;
  }
  return left;
}

function rowAt(offsets: readonly number[], top: number): number {
  const at = lowerBound(offsets, top);
  return Math.max(0, Math.min(offsets.length - 2, offsets[at] === top ? at : at - 1));
}

interface Geometry {
  width: number;
  height: number;
  top: number;
  measured: ReadonlyMap<string, { key: string; height: number }>;
}

function useGeometry(
  viewport: { current: HTMLDivElement | null }, keys: ReadonlyMap<string, string>,
) {
  const [geometry, setGeometry] = useState<Geometry>({ width: 0, height: 0, top: 0, measured: new Map() });
  const observer = useRef<ResizeObserver | null>(null);
  const observed = useRef(new Set<Element>());
  const measure = useRef<() => void>(() => {});

  useLayoutEffect(() => {
    measure.current = () => {
      const host = viewport.current;
      if (host === null) return;
      const { clientWidth: width, clientHeight: height, scrollTop: top } = host;
      const boxes = new Map<string, { key: string; height: number }>();
      if (observer.current !== null && width > 0 && height > 0) {
        for (const row of observed.current) {
          if (row.parentElement !== host.firstElementChild || !(row instanceof HTMLElement)) continue;
          const at = row.dataset.viewAt;
          const key = at === undefined ? undefined : keys.get(at);
          const box = row.getBoundingClientRect().height;
          if (at !== undefined && key !== undefined && Number.isFinite(box) && box > 0) {
            boxes.set(at, { key, height: Math.max(ESTIMATE, box) });
          }
        }
      }
      setGeometry((old) => {
        const resized = width > 0 && old.width > 0 && width !== old.width;
        let measured: Map<string, { key: string; height: number }> | undefined = resized ? new Map() : undefined;
        if (!resized) {
          for (const [at, { key }] of old.measured) {
            if (keys.get(at) !== key) (measured ??= new Map(old.measured)).delete(at);
          }
        }
        for (const [at, box] of boxes) {
          const previous = (measured ?? old.measured).get(at);
          if (previous?.key !== box.key || previous.height !== box.height) {
            (measured ??= new Map(old.measured)).set(at, box);
          }
        }
        const knownWidth = width || old.width;
        if (measured === undefined && old.width === knownWidth && old.height === height && old.top === top) return old;
        return { width: knownWidth, height, top, measured: measured ?? old.measured };
      });
    };
  }, [keys, viewport]);

  useLayoutEffect(() => {
    const host = viewport.current;
    if (host === null || typeof ResizeObserver === 'undefined') return;
    const resize = new ResizeObserver(() => measure.current());
    observer.current = resize;
    resize.observe(host);
    return () => {
      resize.disconnect();
      observer.current = null;
      observed.current.clear();
    };
  }, [viewport]);

  function measureAttached(): void {
    const host = viewport.current;
    const resize = observer.current;
    if (host !== null && resize !== null) {
      const mounted = new Set(host.firstElementChild?.children);
      for (const row of observed.current) if (!mounted.has(row)) resize.unobserve(row);
      for (const row of mounted) if (!observed.current.has(row)) resize.observe(row, { box: 'border-box' });
      observed.current = mounted;
    }
    measure.current();
  }

  return { geometry, measureAttached, readViewport: () => measure.current() };
}

function directRow(track: HTMLElement, target: EventTarget | null): HTMLLIElement | null {
  let child = target instanceof Element ? target : target instanceof Node ? target.parentElement : null;
  while (child !== null && child !== track) {
    if (child.parentElement === track) return child instanceof HTMLLIElement ? child : null;
    child = child.parentElement;
  }
  return null;
}

function reveal(offsets: readonly number[], index: number, top: number, height: number): number {
  const start = offsets[index]!;
  const end = offsets[index + 1]! - height;
  if (height === 0) return top;
  return Math.max(Math.min(start, end), Math.min(top, Math.max(start, end)));
}

function ListRow({ item, record, index, count, active, selected, top, children }: {
  item: BoundItem;
  record: unknown;
  index: number;
  count: number;
  active: boolean;
  selected: boolean;
  top: number;
  children: ReactNode;
}) {
  const interaction = useContext(ViewInteractionContext);
  const row = useRef<HTMLLIElement>(null);
  const visibility = useVisibilitySite();
  useViewTooltipOn(row, () => item.item.tooltip ?? '');
  useLayoutEffect(() => { updateViewVisibility(visibility, row.current, item.on, interaction, record); });
  return (
    <li
      ref={row}
      role="listitem"
      aria-posinset={index + 1}
      aria-setsize={count}
      className="combine-view__list-item"
      data-testid="view-list-row"
      data-view-index={index}
      data-view-at={item.at}
      aria-current={selected ? 'true' : undefined}
      tabIndex={active ? 0 : -1}
      style={{ top }}
    >
      <ViewBindingContext.Provider value={record}>{children}</ViewBindingContext.Provider>
    </li>
  );
}

export function ViewList({ items, records, tooltip, drawItem, pageEnd, rowAnchor }: {
  items: readonly BoundItem[];
  records: readonly unknown[];
  tooltip?: string | undefined;
  /** The View's DrawNode for an item, carrying its authored path through the bound tree. */
  drawItem(item: BoundNode, index: number): ReactElement<{ path: string }>;
  pageEnd?: ReactNode;
  /** Keeps the reading position by row when this list replaces an earlier draw of it. */
  rowAnchor?: RowAnchorAccess | undefined;
}) {
  const interaction = useContext(ViewInteractionContext);
  const selection = interaction?.selection;
  const viewport = useViewBoundary<HTMLDivElement>();
  useViewTooltipOn(viewport, () => tooltip ?? '');
  const keys = useMemo(() => new Map(items.map(({ at, item }) => [at, JSON.stringify(shows(item))])), [items]);
  const positions = useMemo(() => new Map(items.map(({ at }, index) => [at, index])), [items]);
  const { geometry, measureAttached, readViewport } = useGeometry(viewport, keys);
  const offsets = useMemo(() => {
    const next = [0];
    for (const { at } of items) {
      const box = geometry.measured.get(at);
      next.push(next[next.length - 1]! + (box !== undefined && box.key === keys.get(at) ? box.height : ESTIMATE));
    }
    return next;
  }, [geometry.measured, items, keys]);
  const selected = useMemo(
    () => items.findIndex(({ at }) => matchesViewSelection(records, selection, at)), [items, records, selection],
  );
  const [active, setActive] = useState<{ at?: string; index: number }>({ index: 0 });
  const activeIndex = (active.at === undefined ? undefined : positions.get(active.at))
    ?? Math.max(0, Math.min(active.index, items.length - 1));
  const total = offsets[items.length]!;
  const top = Math.min(geometry.top, Math.max(0, total - geometry.height));
  const from = geometry.height === 0 ? 0 : Math.max(0, rowAt(offsets, top) - OVERSCAN);
  const to = Math.min(items.length, geometry.height === 0 ? UNMEASURED_ROWS
    : lowerBound(offsets, top + geometry.height) + OVERSCAN);
  const mounted = Array.from({ length: to - from }, (_, index) => from + index);
  if (items.length > 0 && (activeIndex < from || activeIndex >= to)) {
    mounted.push(activeIndex);
    mounted.sort((a, b) => a - b);
  }
  const drawnItems = mounted.map((index) => ({ index, child: drawItem(items[index]!.item, index) }));
  // DrawNode already names a child by the View path, not by its position in the DOM.
  // Remove the variable item segment to recover the same collection site in later draws.
  const firstItem = drawnItems[0];
  const itemSuffix = firstItem === undefined ? undefined : `/items/${firstItem.index}/item`;
  const itemPath = firstItem?.child.props.path;
  const siteKey = itemSuffix !== undefined && typeof itemPath === 'string' && itemPath.endsWith(itemSuffix)
    ? `list:${itemPath.slice(0, -itemSuffix.length)}` : undefined;

  const typeAhead = useMemo(createTypeAhead, [records, items[0]?.at, items.length]);
  const lastFocus = useRef<Element | null>(null);
  const focusPending = useRef(false);
  const keyboardReveal = useRef<{ at: string; top: number } | null>(null);
  const restore = useRef<{
    held: SelectionValue; current: () => boolean; fallback: () => void; frame: number | null;
  } | null>(null);
  const finishRestore = useRef(() => {});
  const heldReveals = useRef(0);
  const rowKeys = useMemo(
    () => rowAnchor === undefined ? [] : items.map(({ at }) => rowAnchor.keyAt(at)), [items, rowAnchor],
  );
  // Nothing is written before the earlier draw's anchor has been read.
  const placed = useRef(false);
  /** The row placed at the anchor's offset, kept there until the user or a new input moves the list. */
  const hold = useRef<{ at: string; offset: number; top: number } | null>(null);
  const previous = useRef<{
    offsets: number[]; items: readonly BoundItem[]; height: number;
    selected: number; selection: typeof selection; records: typeof records;
  } | null>(null);

  function adopt(index: number): void {
    const at = items[index]?.at;
    if (at !== undefined && (active.index !== index || active.at !== at)) setActive({ at, index });
  }

  function focusRow(index: number): boolean {
    const row = viewport.current?.querySelector<HTMLLIElement>(`:scope > ul > li[data-view-index="${index}"]`);
    if (row == null || !viewElementIsLive(row)) return false;
    row.focus(NO_SCROLL);
    return document.activeElement === row;
  }

  function matchingRef(held: SelectionValue): number {
    return selection === undefined ? -1 : items.findIndex(({ at }) => /^\/\d+$/.test(at)
      && matchesViewSelection(records, { ...selection, held }, at));
  }

  function writeAnchor(top: number, height: number): void {
    if (rowAnchor === undefined || !placed.current || height === 0) return;
    const shows = (index: number) => rowKeys[index] != null
      && offsets[index]! < top + height && offsets[index + 1]! > top;
    const kept = hold.current;
    let index = kept === null ? selected : positions.get(kept.at) ?? -1;
    if (kept === null && (index === -1 || !shows(index))) {
      index = rowAt(offsets, top);
      while (index < items.length && !shows(index)) index += 1;
    }
    const key = rowKeys[index];
    if (key == null) return;
    rowAnchor.write({ key, offset: kept?.offset ?? offsets[index]! - top, order: rowKeys, index });
  }

  function revealRow(host: HTMLElement, index: number): void {
    hold.current = null;
    adopt(index);
    host.scrollTop = reveal(offsets, index, host.scrollTop, host.clientHeight);
    readViewport();
  }

  function move(index: number, origin: 'keyboard' | 'pointer'): void {
    const host = viewport.current;
    if (host === null) return;
    const next = Math.min(items.length - 1, Math.max(0, index));
    const item = items[next];
    if (item === undefined) return;
    hold.current = null;
    if (origin === 'keyboard') adopt(next);
    host.scrollTop = reveal(offsets, next, host.scrollTop, host.clientHeight);
    keyboardReveal.current = origin === 'keyboard' ? { at: item.at, top: host.scrollTop } : null;
    readViewport();
    focusPending.current = !focusRow(next);
  }

  const track = useViewEvents<HTMLUListElement>((event) => {
    const list = viewport.current?.firstElementChild;
    if (!(list instanceof HTMLElement) || interaction?.enabled() === false) return;
    const row = directRow(list, event.target);
    if (row === null) return;
    const index = Number(row.dataset.viewIndex);
    const item = items[index];
    if (item === undefined || item.at !== row.dataset.viewAt) return;
    if (event instanceof MouseEvent) {
      const trigger = viewPointerTrigger(event);
      if (trigger === null) return;
      hold.current = null;
      const before = heldReveals.current;
      const focusFirst = trigger.kind === 'click' && offersRowDetail(interaction, item.on, item.at);
      if (trigger.kind === 'click') adopt(index);
      if (focusFirst) row.focus(NO_SCROLL);
      dispatchViewEvent(interaction, item.on, event, 'authored',
        focusFirst ? { at: item.at, element: row, record: resolvePointer(records, item.at) } : undefined);
      if (trigger.kind === 'click' && row.parentElement === list && row.dataset.viewIndex === String(index)
        && row.dataset.viewAt === item.at && viewElementIsLive(row)) {
        typeAhead.reset();
        if (focusFirst) {
          if (heldReveals.current === before && viewport.current !== null) {
            const host = viewport.current;
            host.scrollTop = reveal(offsets, index, host.scrollTop, host.clientHeight);
            readViewport();
          }
        } else if (heldReveals.current === before) move(index, 'pointer');
        else {
          // Intake revealed a new held match during dispatch. Focus the clicked row without undoing it.
          focusPending.current = false;
          row.focus(NO_SCROLL);
        }
      }
      return;
    }
    if (event.isComposing) return;
    const onRow = event.target === row;
    if (plainViewKey(event)) {
      let next: number | undefined;
      switch (event.key) {
        case 'ArrowUp': next = index - 1; break;
        case 'ArrowDown': next = index + 1; break;
        case 'Home': next = 0; break;
        case 'End': next = items.length - 1; break;
        case 'PageUp':
        case 'PageDown': {
          const sign = event.key === 'PageUp' ? -1 : 1;
          const page = rowAt(offsets, offsets[index]! + sign * geometry.height);
          next = geometry.height === 0 ? index + sign * 10
            : sign < 0 ? Math.min(page, index - 1) : Math.max(page, index + 1);
          break;
        }
        case 'Enter':
        case 'Escape':
          if (onRow && !event.repeat) {
            typeAhead.reset();
            dispatchViewEvent(interaction, item.on, event, event.key === 'Enter' ? 'activate' : 'clear',
              { at: item.at, element: row, record: resolvePointer(records, item.at) });
          }
          return;
      }
      if (next !== undefined) {
        if (!onRow) return;
        typeAhead.reset();
        claimViewEvent(event);
        move(next, 'keyboard');
        return;
      }
    }
    if (dispatchViewEvent(interaction, item.on, event) || !onRow) return;
    const match = typeAhead.find(event, index, items.length, (i) => firstCollectionText(items[i]!.item));
    if (match !== -1) {
      claimViewEvent(event);
      move(match, 'keyboard');
    }
  });

  useLayoutEffect(() => {
    const host = viewport.current;
    if (host === null) return;
    const before = previous.current;
    const scrollTop = host.scrollTop;
    const keyboard = keyboardReveal.current;
    const destination = keyboard?.top === scrollTop ? positions.get(keyboard.at) : undefined;
    if (destination === undefined) keyboardReveal.current = null;
    if (hold.current !== null && hold.current.top !== scrollTop) hold.current = null;
    let nextTop = scrollTop;
    // Keep the same first visible item at the same point in the viewport as estimates settle.
    if (before !== null && before.offsets !== offsets && before.height > 0) {
      const first = rowAt(before.offsets, scrollTop);
      const at = before.items[first]?.at;
      const next = at === undefined ? undefined : positions.get(at);
      if (next !== undefined) nextTop += offsets[next]! - before.offsets[first]!;
    }
    const changedData = (selected !== -1 || hold.current !== null) && before !== null && before.records !== records
      && (before.items.length !== items.length || items.some(({ at }, index) =>
        before.items[index]?.at !== at
        || !sameSelectionValue(resolvePointer(before.records, at), resolvePointer(records, at)),
      ));
    if (changedData || !sameSelectionValue(before?.selection?.held, selection?.held)) hold.current = null;
    if (rowAnchor !== undefined && !placed.current && geometry.height > 0) {
      placed.current = true;
      const anchor = rowAnchor.read();
      const target = anchor === undefined ? null : resolveAnchor(anchor, rowKeys);
      if (target !== null) hold.current = { at: items[target.index]!.at, offset: target.offset, top: scrollTop };
    }
    let revealHeld = false;
    if (selected !== -1) {
      const heldChanged = !sameSelectionValue(before?.selection?.held, selection?.held);
      if (heldChanged) heldReveals.current += 1;
      const boxChanged = before?.offsets[selected] !== offsets[selected]
        || before?.offsets[selected + 1] !== offsets[selected + 1] || before?.height !== geometry.height;
      const wasVisible = before !== null && before.offsets[selected]! < scrollTop + before.height
        && before.offsets[selected + 1]! > scrollTop;
      // An ordinary scroll may measure more rows. Treat that as a selection reveal only if the
      // selected row was already visible and its geometry changed.
      revealHeld = before?.selected !== selected || before.selection?.pointer !== selection?.pointer
        || heldChanged || changedData
        || (destination === undefined && boxChanged && (wasVisible || before?.height === 0));
    }
    const held = hold.current;
    if (held !== null) {
      // Rows measured above it move the held row; follow it instead of revealing the selection.
      nextTop = offsets[positions.get(held.at)!]! - held.offset;
      keyboardReveal.current = null;
    } else if (revealHeld) {
      nextTop = reveal(offsets, selected, nextTop, geometry.height);
      keyboardReveal.current = null;
    } else if (destination !== undefined && (before?.offsets !== offsets || before.height !== geometry.height)) {
      // A keyboard jump can mount previously estimated rows. Keep the destination in view
      // while they settle, unless the viewport has since moved away from our own scroll.
      nextTop = reveal(offsets, destination, nextTop, geometry.height);
    }
    const scrollHeight = pageEnd == null ? total : Math.max(total, host.scrollHeight);
    nextTop = Math.max(0, Math.min(nextTop, scrollHeight - geometry.height));
    if (nextTop !== scrollTop) host.scrollTop = nextTop;
    if (keyboardReveal.current !== null) keyboardReveal.current.top = host.scrollTop;
    if (held !== null) held.top = host.scrollTop;
    previous.current = { offsets, items, height: geometry.height, selected, selection, records };
    if (items.length > 0) adopt(activeIndex);
    const focused = lastFocus.current;
    if (focused !== null && !host.contains(focused)) {
      lastFocus.current = null;
      if (host.ownerDocument.activeElement === host.ownerDocument.body && focusRow(activeIndex)) {
        focusPending.current = false;
      }
    }
    if (focusPending.current && focusRow(activeIndex)) focusPending.current = false;
    finishRestore.current = () => {
      if (restore.current === null || restore.current.frame !== null) return;
      const { held, current, fallback } = restore.current;
      const index = matchingRef(held);
      if (!current() || (index !== -1 && focusRow(index))) restore.current = null;
      else if (index === -1 || index === activeIndex) {
        restore.current = null;
        fallback();
      } else {
        revealRow(host, index);
      }
    };
    finishRestore.current();
    writeAnchor(host.scrollTop, host.clientHeight);
    measureAttached();
  });

  useLayoutEffect(() => {
    const host = viewport.current;
    if (host === null || selection === undefined || siteKey === undefined) return;
    return registerViewRows(host, {
      key: siteKey,
      restore(held, current, fallback) {
        const index = matchingRef(held);
        if (index === -1 || !current()) return false;
        revealRow(host, index);
        if (!focusRow(index)) {
          // Let the newly revealed virtual row commit. Resolve its Ref again before focusing.
          const frame = requestAnimationFrame(() => {
            if (restore.current?.frame !== frame) return;
            restore.current.frame = null;
            finishRestore.current();
          });
          restore.current = { held, current, fallback, frame };
        }
        return true;
      },
    });
  });
  useLayoutEffect(() => () => {
    const request = restore.current;
    restore.current = null;
    if (request !== null) {
      if (request.frame !== null) cancelAnimationFrame(request.frame);
      queueMicrotask(request.fallback);
    }
  }, []);

  return (
    <div className="combine-view__list-scroll" data-testid="view-list" data-view-rows="" ref={viewport} onScroll={(event) => {
      if (event.target !== event.currentTarget) return;
      if (keyboardReveal.current?.top !== event.currentTarget.scrollTop) keyboardReveal.current = null;
      if (hold.current?.top !== event.currentTarget.scrollTop) hold.current = null;
      writeAnchor(event.currentTarget.scrollTop, event.currentTarget.clientHeight);
      readViewport();
    }}>
      <ul
        className="combine-view__list"
        role="list"
        ref={track}
        style={{ height: total }}
        onFocus={(event) => {
          const row = directRow(event.currentTarget, event.target);
          if (row === null) return;
          if (event.nativeEvent.target !== row || row.dataset.viewAt !== keyboardReveal.current?.at) {
            keyboardReveal.current = null;
          }
          lastFocus.current = event.target;
          adopt(Number(row.dataset.viewIndex));
        }}
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget) && event.target.isConnected) {
            lastFocus.current = null;
            keyboardReveal.current = null;
          }
        }}
      >
        {drawnItems.map(({ index, child }) => {
          const item = items[index]!;
          return (
            <ListRow
              key={item.at}
              item={item}
              record={resolvePointer(records, item.at)}
              index={index}
              count={items.length}
              selected={index === selected}
              active={index === activeIndex}
              top={offsets[index]!}
            >
              {child}
            </ListRow>
          );
        })}
      </ul>
      {pageEnd}
    </div>
  );
}
