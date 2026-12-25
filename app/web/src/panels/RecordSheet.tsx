/**
 * All of one record of a data panel, over the panel's content. It opens only when the user asks, never
 * takes the focus, and follows the row the user goes to.
 */
import { type CSSProperties, type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { type ShownRecord, findRecord, recordAt, recordName } from '../model/recordFields';
import type { JsonObject } from '../model/records';
import { focusGivenBack, viewElementIsLive } from '../renderers/view/viewEvents';
import { RecordFields } from './RecordFields';
import { attachRenderedLinks } from './renderedLinks';

/** A panel at least this wide has the sheet at its right; a narrower one below or above the row. */
const WIDE = 640;
const LINE = 28;

/** The records a panel shows. `keys` are its own names for them, when it has any. */
export interface SheetRecords {
  recordType: string;
  records: readonly unknown[];
  keys: readonly (string | null)[] | undefined;
}

const openers = new WeakMap<Element, () => void>();

/** Shows all fields of the record that is active in a data panel, given its `.data-panel` element. */
export function showActiveRecord(panel: Element | null): void {
  if (panel !== null) openers.get(panel)?.();
}

const rowOf = (element: Element | null): HTMLElement | null => element?.closest<HTMLElement>('[data-view-at]') ?? null;
/** The record of the result a row belongs to: `/3` and `/3/comments/1` are both of record 3. */
const indexOf = (row: HTMLElement): number => Number(/^\/(\d+)(?:\/|$)/.exec(row.dataset['viewAt'] ?? '')?.[1] ?? Number.NaN);

/** What takes typed keys or a menu of its own inside a panel. */
const keepsKeys = (element: Element, scope: Element): boolean => {
  const own = element.closest('input, textarea, select, [contenteditable="true"], [role="menu"], [role="listbox"], [role="dialog"], [role="alertdialog"]');
  return own !== null && own !== scope && scope.contains(own);
};

const isShowFields = (event: KeyboardEvent): boolean => {
  if (event.altKey || event.shiftKey || (event.key.toLowerCase() !== 'i' && event.code !== 'KeyI')) return false;
  const mac = navigator.platform.startsWith('Mac');
  return event.metaKey === mac && event.ctrlKey === !mac;
};

async function copyJson(record: JsonObject): Promise<string> {
  try {
    if (navigator.clipboard === undefined) throw new Error('there is no clipboard here');
    await navigator.clipboard.writeText(JSON.stringify(record, null, 2));
    return 'Copied';
  } catch (cause) {
    return `Couldn't copy: ${cause instanceof Error ? cause.message : String(cause)}`;
  }
}

export function RecordSheet({ panel, shown, nowMs, openUrlPort }: {
  /** The panel's own element, which this comes right after. */
  panel: RefObject<HTMLElement | null>;
  /** Null when the panel shows no records. */
  shown: SheetRecords | null;
  nowMs: number;
  openUrlPort: OpenUrlPort;
}) {
  // `opening` tells one record from the next: what is unfolded and scrolled is one record's.
  const [sheet, setSheet] = useState<{ at: ShownRecord; recordType: string; opening: number } | null>(null);
  /** What had the focus last in the panel or the popup it is in, outside the sheet. */
  const place = useRef<HTMLElement | null>(null);
  const layer = useRef<HTMLDivElement>(null);

  // The same record among newer ones, or the last there was of it.
  const found = sheet === null || shown === null || shown.recordType !== sheet.recordType ? null
    : findRecord(shown.records, shown.keys, sheet.at);
  const closes = sheet !== null && shown?.recordType !== sheet.recordType;
  if (closes) setSheet(null);
  else if (sheet !== null && found !== null && (found.record !== sheet.at.record || found.index !== sheet.at.index)) {
    setSheet({ ...sheet, at: found });
  }

  const drawn = useRef<SheetRecords | null>(null);
  const latest = useRef({ shown, sheet, found });
  latest.current = { shown, sheet, found };
  /** The place of the open sheet's record, null when it is gone. It outlives the sheet, which gives the focus back. */
  const index = useRef<number | null>(null);
  if (sheet !== null) index.current = found?.index ?? null;
  // Runs after the panel's own drawing, so that `drawn` is behind `latest` while rows move in it.
  useLayoutEffect(() => { drawn.current = shown; });

  const scope = useCallback((): HTMLElement | null =>
    panel.current?.closest<HTMLElement>('[role="dialog"]') ?? panel.current, [panel]);
  const open = useCallback((at: ShownRecord) => {
    const type = latest.current.shown?.recordType;
    // A popup has the focus before this can hear of it.
    const now = document.activeElement;
    if (place.current === null && now instanceof HTMLElement && scope()?.contains(now) === true) place.current = now;
    if (type !== undefined) setSheet((before) => ({ at, recordType: type, opening: (before?.opening ?? 0) + 1 }));
  }, [scope]);
  /** The record at an element, or the only one there is. */
  const recordOf = useCallback((element: Element | null): ShownRecord | null => {
    const { shown } = latest.current;
    if (shown === null) return null;
    const row = rowOf(element);
    if (row !== null && panel.current?.contains(row) === true) return recordAt(shown.records, shown.keys, indexOf(row));
    return shown.records.length === 1 ? recordAt(shown.records, shown.keys, 0) : null;
  }, [panel]);

  /** Gives the focus back to where the reader was, else to the record's row, else to the panel. */
  const giveBack = useCallback(() => {
    const root = scope();
    const rows = [...panel.current?.querySelectorAll<HTMLElement>('[data-view-at]') ?? []];
    const last = place.current;
    const row = last === null ? null : rowOf(last);
    const targets = [
      ...(last !== null && (row === null || indexOf(row) === index.current) ? [last] : []),
      ...rows.filter((each) => indexOf(each) === index.current),
      panel.current,
    ];
    for (const target of targets) {
      if (target == null || !viewElementIsLive(target)) continue;
      target.focus({ preventScroll: true });
      if (document.activeElement === target) return;
    }
  }, [panel, scope]);

  useEffect(() => {
    const element = panel.current;
    if (element === null) return;
    openers.set(element, () => {
      const rows = [...element.querySelectorAll<HTMLElement>('[data-view-at]')].filter(viewElementIsLive);
      const last = place.current === null ? null : rowOf(place.current);
      const at = recordOf(last !== null && rows.includes(last) ? last : rows.find((row) => row.tabIndex === 0) ?? null);
      if (at !== null) open(at);
    });
    // On the document and before every other: one Escape closes the sheet and does nothing else.
    const escape = (event: KeyboardEvent) => {
      const target = event.target as Element;
      const root = scope();
      if (event.key !== 'Escape' || latest.current.sheet === null || event.isComposing || event.keyCode === 229
        || root === null || !viewElementIsLive(element)) return;
      const dialogs = document.querySelectorAll('[role="dialog"], [role="alertdialog"]');
      const here = target === document.body ? (dialogs[dialogs.length - 1] ?? element) === root
        : (root.contains(target) || layer.current?.contains(target) === true) && !keepsKeys(target, root);
      if (!here) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!event.repeat) setSheet(null);
    };
    const key = (event: KeyboardEvent) => {
      const target = event.target as Element;
      const root = scope();
      const inSheet = layer.current?.contains(target) === true;
      if (!isShowFields(event) || root === null || !viewElementIsLive(element)
        || !(inSheet || root.contains(target)) || keepsKeys(target, root)) return;
      const at = recordOf(target);
      if (latest.current.sheet === null && at === null) return;
      event.preventDefault();
      if (event.repeat) return;
      if (latest.current.sheet !== null) setSheet(null);
      else if (at !== null) open(at);
    };
    /** The user goes to a row, which the open sheet then shows. */
    const follow = (row: HTMLElement | null) => {
      const { sheet, found } = latest.current;
      if (sheet === null || row === null || !element.contains(row)) return;
      const at = recordOf(row);
      if (at !== null && (at.index !== sheet.at.index || found === null)) open(at);
    };
    // A click on the row that has the focus already: it took the focus as the sheet's record went. The
    // View can keep a click for itself, so this hears it before.
    const clicked = (event: MouseEvent) => follow(rowOf(event.target as Element));
    const focused = (event: FocusEvent) => {
      const target = event.target as HTMLElement;
      if (layer.current?.contains(target) === true || scope()?.contains(target) !== true || target.closest('[role="menu"]') !== null) return;
      place.current = target;
      // A row the panel focused itself, as it drew newer records, isn't one the user went to.
      if (focusGivenBack() === null && drawn.current === latest.current.shown) follow(rowOf(target));
    };
    document.addEventListener('keydown', escape, true);
    document.addEventListener('keydown', key);
    document.addEventListener('focusin', focused);
    element.addEventListener('click', clicked, true);
    return () => {
      openers.delete(element);
      document.removeEventListener('keydown', escape, true);
      document.removeEventListener('keydown', key);
      document.removeEventListener('focusin', focused);
      element.removeEventListener('click', clicked, true);
    };
  }, [open, panel, recordOf, scope]);

  return sheet !== null && !closes && (
    <Sheet {...sheet} gone={found === null} panel={panel} layer={layer} place={place} nowMs={nowMs}
      openUrlPort={openUrlPort} giveBack={giveBack} onClose={() => setSheet(null)} />
  );
}

interface Box {
  wide: boolean;
  height: number;
  top: boolean;
}

function Sheet({ at, recordType, opening, gone, panel, layer, place, nowMs, openUrlPort, giveBack, onClose }: {
  at: ShownRecord;
  recordType: string;
  opening: number;
  gone: boolean;
  panel: RefObject<HTMLElement | null>;
  layer: RefObject<HTMLDivElement | null>;
  place: RefObject<HTMLElement | null>;
  nowMs: number;
  openUrlPort: OpenUrlPort;
  giveBack: () => void;
  onClose: () => void;
}) {
  const [box, setBox] = useState<Box | null>(null);
  const [copied, setCopied] = useState<{ record: JsonObject; said: string } | null>(null);

  const measure = useCallback(() => {
    const element = panel.current;
    if (element === null) return;
    const outer = element.getBoundingClientRect();
    const content = element.querySelector(':scope > .data-panel-content:not([hidden])')?.getBoundingClientRect();
    const start = Math.min(Math.max(outer.top, content?.top ?? outer.top), outer.bottom);
    const height = outer.bottom - start;
    const wide = outer.width >= WIDE;
    const line = place.current !== null && rowOf(place.current) !== null ? place.current.getBoundingClientRect() : null;
    // The sheet takes one half, and the row is in the half its first line is mostly in.
    const top = !wide && line !== null && line.top + Math.min(line.height, LINE) / 2 > start + height / 2;
    setBox((before) => before?.wide === wide && before.height === height && before.top === top ? before : { wide, height, top });
  }, [panel, place]);
  useLayoutEffect(measure, [measure, opening]);
  useEffect(() => {
    const element = panel.current;
    if (element === null) return;
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    observer?.observe(element);
    window.addEventListener('resize', measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, [measure, panel]);

  useEffect(() => layer.current === null ? undefined : attachRenderedLinks(layer.current, openUrlPort), [layer, openUrlPort]);
  // However it closes, the focus doesn't go down with it.
  const back = useRef(giveBack);
  back.current = giveBack;
  useLayoutEffect(() => {
    const element = layer.current;
    return () => { if (element?.contains(document.activeElement) === true) back.current(); };
  }, [layer]);

  const name = recordName(at.record, at.index);
  return (
    <div className="record-sheet-layer" ref={layer} data-placed={box?.wide === false ? (box.top ? 'top' : 'bottom') : 'right'}
      style={{ '--sheet-room': `${box?.height ?? 0}px` } as CSSProperties}>
      <section className="record-sheet" aria-label={name} tabIndex={-1} data-testid="record-sheet">
        <header className="record-sheet-head">
          <h3 title={name}>{name}</h3>
          <span className="record-word" title={recordType}>{recordType}</span>
          <span className="record-sheet-actions">
            <button type="button" onClick={(event) => {
              const { record } = at;
              if (event.detail < 2) void copyJson(record).then((said) => setCopied({ record, said }));
            }}>Copy as JSON</button>
            <button type="button" onClick={onClose}>Close</button>
            <span className="record-word" aria-live="polite">{copied?.record === at.record ? copied.said : ''}</span>
          </span>
        </header>
        <div className="record-sheet-body" key={opening} tabIndex={0} role="group" aria-label="All fields">
          {gone && <p className="record-sheet-gone" role="status">This record is no longer in the panel.</p>}
          <div data-greyed={gone ? 'true' : undefined}>
            <RecordFields record={at.record} recordType={recordType} nowMs={nowMs} />
          </div>
        </div>
      </section>
    </div>
  );
}
