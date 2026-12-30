/**
 * All of one record of a data panel, over the panel's content. It opens only when the user asks, never
 * takes the focus, and follows the row the user goes to.
 */
import { type CSSProperties, type RefObject, useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import { type ShownRecord, findRecord, recordAt, recordName } from '../model/recordFields';
import type { JsonObject } from '../model/records';
import { type PlainRecords, plainRecords } from '../renderers/plainRecords';
import { focusGivenBack, viewElementIsLive } from '../renderers/view/viewEvents';
import { ignoreDoubleClick } from './doubleClick';
import { RecordFields } from '../renderers/RecordFields';
import { attachRenderedLinks } from './renderedLinks';
import './recordSheet.css';

/** A panel at least this wide has the sheet at its right; a narrower one below or above the row. */
const WIDE = 640;
const LINE = 28;
const EDGE = 4;

/** The records a panel shows. `keys` are its own names for them, when it has any. */
export interface SheetRecords {
  recordType: string;
  records: readonly unknown[];
  keys?: readonly (string | null)[] | undefined;
  log?: PlainRecords['log'];
}

const openers = new WeakMap<Element, () => boolean>();

/** Shows all fields of the record that is active in a data panel, given its `.data-panel` element. False when there is none. */
export function showActiveRecord(panel: Element | null): boolean {
  return panel !== null && openers.get(panel)?.() === true;
}

const rowOf = (element: Element | null): HTMLElement | null => element?.closest<HTMLElement>('[data-view-at], .records-log-line') ?? null;
/** The record of the result a row belongs to: `/3` and `/3/comments/1` are both of record 3. */
const indexOf = (row: HTMLElement): number => row.matches('.records-log-line') ? [...row.parentElement!.children].indexOf(row) : Number(/^\/(\d+)(?:\/|$)/.exec(row.dataset['viewAt'] ?? '')?.[1] ?? Number.NaN);

/** No dialog is over a panel or a popup, for a key that nothing with the focus gets. */
export const isOnTop = (scope: Element): boolean => {
  const dialogs = document.querySelectorAll('[role="dialog"], [role="alertdialog"]');
  return (dialogs[dialogs.length - 1] ?? scope) === scope;
};

/** A popup's question has all of the popup's keys until it is answered. */
const asks = (scope: Element): boolean => scope.querySelector('[data-own-keys="all"]') !== null;

/** What takes typed keys or a menu of its own inside a panel or a popup. */
const keepsKeys = (element: Element, scope: Element): boolean => {
  if (asks(scope)) return true;
  const own = element.closest('input, textarea, [role="combobox"], [contenteditable="true"], [role="menu"], [role="listbox"], [role="dialog"], [role="alertdialog"], [data-own-keys]');
  return own !== null && own !== scope && scope.contains(own);
};

/** Where the webview's own menu is of use, or another one is at home. */
const KEEPS_MENU = 'a, [role="link"], button:not(h3 > button[aria-expanded]), input, textarea, select, [contenteditable="true"], .combine-view__diff-body, .combine-view__diff-comments';
const isSelected = (node: Node): boolean => {
  const selection = document.getSelection();
  return selection !== null && !selection.isCollapsed && selection.rangeCount > 0 && selection.getRangeAt(0).intersectsNode(node);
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

interface Menu {
  at: ShownRecord;
  x: number;
  y: number;
}

export function RecordSheet({ panel, view, plain, nowMs, openUrlPort }: {
  /** The panel's own element, which this comes right after. */
  panel: RefObject<HTMLElement | null>;
  /** What the panel's View draws, null without one. */
  view: SheetRecords | null;
  /** The content drawn without a View, null while it isn't shown. */
  plain: RefObject<HTMLElement | null> | null;
  nowMs: number;
  openUrlPort: OpenUrlPort;
}) {
  // `opening` tells one record from the next: what is unfolded and scrolled is one record's.
  const [sheet, setSheet] = useState<{ at: ShownRecord; recordType: string; opening: number } | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  /** What had the focus last in the panel or the popup it is in, outside the sheet. */
  const place = useRef<HTMLElement | null>(null);
  const layer = useRef<HTMLDivElement>(null);
  /** The reader stepped to the line, so it is scrolled into sight. */
  const stepped = useRef(false);

  // A table or a log without a View changes by itself, so it is asked, and watched while the sheet is open.
  const read = (): SheetRecords | null => view ?? (plain?.current == null ? null : plainRecords(plain.current));
  const shown = view ?? (sheet === null && menu === null ? null : read());
  const [, changed] = useReducer((count: number) => count + 1, 0);
  const watches = view === null && sheet !== null;
  useEffect(() => {
    const element = plain?.current;
    if (!watches || element == null || typeof MutationObserver === 'undefined') return;
    const observer = new MutationObserver(changed);
    observer.observe(element, { childList: true, subtree: true });
    return () => observer.disconnect();
  }, [plain, watches]);

  // The same record among newer ones, or the last there was of it.
  const found = sheet === null || shown === null || shown.recordType !== sheet.recordType ? null
    : findRecord(shown.records, shown.keys, sheet.at, shown.log !== undefined);
  const closes = sheet !== null && shown?.recordType !== sheet.recordType;
  if (closes) setSheet(null);
  else if (sheet !== null && found !== null && (found.record !== sheet.at.record || found.index !== sheet.at.index)) {
    setSheet({ ...sheet, at: found });
  }
  if (menu !== null && (shown === null || shown.records[menu.at.index] !== menu.at.record)) setMenu(null);

  const drawn = useRef<SheetRecords | null>(null);
  const latest = useRef({ view, read, sheet, found });
  latest.current = { view, read, sheet, found };
  /** The place of the open sheet's record, null when it is gone. It outlives the sheet, which gives the focus back. */
  const index = useRef<number | null>(null);
  if (sheet !== null) index.current = found?.index ?? null;
  // Runs after the panel's own drawing, so that `drawn` is behind `latest` while rows move in it.
  useLayoutEffect(() => { drawn.current = view; });

  const scope = useCallback((): HTMLElement | null =>
    panel.current?.closest<HTMLElement>('[role="dialog"]') ?? panel.current, [panel]);
  const open = useCallback((at: ShownRecord) => {
    const shown = latest.current.read();
    const type = shown?.recordType;
    // Else the line the reader chose goes from under them.
    shown?.log?.pause();
    // A popup has the focus before this can hear of it.
    const now = document.activeElement;
    if (place.current === null && now instanceof HTMLElement && scope()?.contains(now) === true) place.current = now;
    if (type !== undefined) setSheet((before) => ({ at, recordType: type, opening: (before?.opening ?? 0) + 1 }));
  }, [scope]);
  /** The record at an element, in a log the newest line in sight, or the only one there is. */
  const recordOf = useCallback((element: Element | null): ShownRecord | null => {
    const shown = latest.current.read();
    if (shown === null) return null;
    const row = rowOf(element);
    if (row !== null && panel.current?.contains(row) === true) return recordAt(shown.records, shown.keys, indexOf(row));
    if (shown.log !== undefined) return recordAt(shown.records, shown.keys, shown.log.newest());
    return shown.records.length === 1 ? recordAt(shown.records, shown.keys, 0) : null;
  }, [panel]);

  /** What of the open sheet's record is drawn, for the sheet to leave in sight: the row or the line in it the reader was on last. */
  const inSight = useCallback((): Element | null => {
    const last = place.current;
    const row = rowOf(last);
    if (row !== null && panel.current?.contains(row) === true && (index.current === null || indexOf(row) === index.current)) return last;
    return panel.current?.querySelector(`[data-view-at="/${index.current}"], .records-log-line[aria-current]`) ?? null;
  }, [panel]);

  /** Gives the focus back to where the reader was, else to the record's row, else to the panel. */
  const giveBack = useCallback(() => {
    const root = scope();
    // A popup's panel takes no focus, nor does the popup itself: its title does.
    const title = document.getElementById(root?.getAttribute('aria-labelledby') ?? '');
    const rows = [...panel.current?.querySelectorAll<HTMLElement>('[data-view-at]') ?? []];
    const last = place.current;
    const row = last === null ? null : rowOf(last);
    const targets = [
      ...(last !== null && (row === null || indexOf(row) === index.current) ? [last] : []),
      ...rows.filter((each) => indexOf(each) === index.current),
      panel.current,
      root,
      title,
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
      // A table and a list keep their active row drawn, also out of sight.
      const at = recordOf(last !== null && rows.includes(last) ? last : rows.find((row) => row.tabIndex === 0) ?? null);
      if (at === null) return false;
      open(at);
      return true;
    });
    // On the document and before every other: one Escape closes the sheet and does nothing else.
    const escape = (event: KeyboardEvent) => {
      const target = event.target as Element;
      const root = scope();
      if (event.key !== 'Escape' || latest.current.sheet === null || event.isComposing || event.keyCode === 229
        || root === null || !viewElementIsLive(element)) return;
      const here = target === document.body ? isOnTop(root) && !asks(root)
        : (root.contains(target) || layer.current?.contains(target) === true) && !keepsKeys(target, root);
      // A table's popover that is open came after the sheet.
      if (!here || element.querySelector('.records-popover') !== null) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!event.repeat) setSheet(null);
    };
    const key = (event: KeyboardEvent) => {
      const target = event.target as Element;
      const root = scope();
      if (!isShowFields(event) || root === null || !viewElementIsLive(element)) return;
      // A popup's text takes no focus, so after a click on it the focus is nowhere.
      const nowhere = target === document.body && root !== element && isOnTop(root) && !asks(root);
      const inSheet = layer.current?.contains(target) === true;
      if (!nowhere && (!(inSheet || root.contains(target)) || keepsKeys(target, root))) return;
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
      if (at === null) return;
      const { view, read } = latest.current;
      const now = view === null ? read() : null;
      const same = now === null ? found : findRecord(now.records, now.keys, sheet.at, now.log !== undefined);
      if (at.index !== same?.index) open(at);
    };
    // A click on the row that has the focus already: it took the focus as the sheet's record went. The
    // View can keep a click for itself, so this hears it before.
    const clicked = (event: MouseEvent) => follow(rowOf(event.target as Element));
    /** A table without a View moves its focus as it draws, which only what the user does tells from a step. */
    let acting = false;
    const acts = () => {
      acting = true;
      setTimeout(() => { acting = false; }, 0);
    };
    const focused = (event: FocusEvent) => {
      const target = event.target as HTMLElement;
      if (layer.current?.contains(target) === true || scope()?.contains(target) !== true || target.closest('[role="menu"]') !== null) return;
      place.current = target;
      // A row the panel focused itself, as it drew newer records, isn't one the user went to.
      const { view } = latest.current;
      if (view === null ? acting : focusGivenBack() === null && drawn.current === view) follow(rowOf(target));
    };
    // The webview selects the word under a right-click before it asks for a menu, so what the user had
    // selected is known only as the button goes down.
    // null when the menu is asked for by key, which finds the selection as it is.
    let selected: boolean | null = null;
    const pressed = (event: MouseEvent) => {
      const target = event.target as Element;
      selected = isSelected(target);
      // The lines of a running log move on before the click comes, which then belongs to none of them.
      if (event.button === 0 && !event.ctrlKey && target.closest('.records-log-line') !== null) {
        follow(rowOf(target));
        // Also the line it shows already.
        if (latest.current.sheet !== null) latest.current.read()?.log?.pause();
      }
    };
    const typed = () => { selected = null; };
    const context = (event: MouseEvent) => {
      const target = event.target as Element;
      const row = rowOf(target);
      if (row === null || !viewElementIsLive(row) || target.closest(KEEPS_MENU) !== null || (selected ?? isSelected(target))) return;
      const at = recordOf(row);
      if (at === null) return;
      event.preventDefault();
      document.getSelection()?.removeAllRanges();
      // The row the menu is for is the one the reader comes back to, as after a click.
      // A log's line takes no focus; its log does.
      if (!row.contains(document.activeElement)) (row.closest<HTMLElement>('.records-log-scroller') ?? row).focus({ preventScroll: true });
      // By key it has no point of its own, so it opens at the row.
      const box = event.clientX === 0 && event.clientY === 0 ? row.getBoundingClientRect() : null;
      setMenu({ at, x: box === null ? event.clientX : box.left + LINE, y: box === null ? event.clientY : box.top + Math.min(box.height, LINE) });
      if (event.button === 0 && event.ctrlKey) dropClick();
    };
    document.addEventListener('keydown', escape, true);
    document.addEventListener('keydown', key);
    document.addEventListener('focusin', focused);
    for (const type of ['keydown', 'mousedown']) element.addEventListener(type, acts, true);
    element.addEventListener('click', clicked, true);
    element.addEventListener('mousedown', pressed, true);
    element.addEventListener('keydown', typed, true);
    element.addEventListener('contextmenu', context);
    return () => {
      openers.delete(element);
      document.removeEventListener('keydown', escape, true);
      document.removeEventListener('keydown', key);
      document.removeEventListener('focusin', focused);
      for (const type of ['keydown', 'mousedown']) element.removeEventListener(type, acts, true);
      element.removeEventListener('click', clicked, true);
      element.removeEventListener('mousedown', pressed, true);
      element.removeEventListener('keydown', typed, true);
      element.removeEventListener('contextmenu', context);
    };
  }, [open, panel, recordOf, scope]);

  const log = closes ? undefined : shown?.log;
  const line = found?.index ?? null;
  const mark = () => {
    log?.mark(line, stepped.current);
    stepped.current = false;
  };
  const unmark = useCallback(() => latest.current.read()?.log?.mark(null, false), []);
  const step = (by: number) => {
    const at = shown === null || line === null ? null : recordAt(shown.records, shown.keys, line + by);
    if (at === null) return;
    stepped.current = true;
    open(at);
  };
  return (
    <>
      {sheet !== null && !closes && (
        <Sheet {...sheet} step={log === undefined || shown === null ? null : { by: step, first: (line ?? 0) <= 0, last: line === null || line >= shown.records.length - 1 }}
          gone={found === null} panel={panel} layer={layer} inSight={inSight} mark={mark} unmark={unmark} nowMs={nowMs}
          openUrlPort={openUrlPort} giveBack={giveBack} onClose={() => setSheet(null)} />
      )}
      {menu !== null && (
        <RecordMenu {...menu} onShow={() => open(menu.at)} onClose={() => setMenu(null)} />
      )}
    </>
  );
}

/** Ctrl and a click is a right-click on a Mac, and the click still comes after it: it isn't one on the row. */
function dropClick(): void {
  const drop = (event: MouseEvent) => {
    window.removeEventListener('click', drop, true);
    window.removeEventListener('mousedown', drop, true);
    if (event.type === 'mousedown' || !event.ctrlKey) return;
    event.preventDefault();
    event.stopPropagation();
  };
  window.addEventListener('click', drop, true);
  window.addEventListener('mousedown', drop, true);
}

/** What scrolls a panel as a whole: the body of a detail popup. */
const frameOf = (panel: Element): Element | null => {
  const parent = panel.parentElement;
  return parent !== null && ['auto', 'scroll'].includes(getComputedStyle(parent).overflowY) ? parent : null;
};

interface Box {
  wide: boolean;
  height: number;
  top: boolean;
}

function Sheet({ at, recordType, opening, step, gone, panel, layer, inSight, mark, unmark, nowMs, openUrlPort, giveBack, onClose }: {
  at: ShownRecord;
  recordType: string;
  opening: number;
  /** To the lines beside it, for a log alone, where the arrows scroll. */
  step: { by: (lines: number) => void; first: boolean; last: boolean } | null;
  gone: boolean;
  panel: RefObject<HTMLElement | null>;
  layer: RefObject<HTMLDivElement | null>;
  inSight: () => Element | null;
  mark: () => void;
  unmark: () => void;
  nowMs: number;
  openUrlPort: OpenUrlPort;
  giveBack: () => void;
  onClose: () => void;
}) {
  const [box, setBox] = useState<Box | null>(null);
  const [copied, setCopied] = useState<{ record: JsonObject; said: string } | null>(null);

  const measure = useCallback((stays = false) => {
    const element = panel.current;
    if (element === null) return;
    // A panel as high as its content is scrolled by the popup's body, and only a part of it is in sight.
    const whole = element.getBoundingClientRect();
    const frame = frameOf(element)?.getBoundingClientRect() ?? whole;
    const outer = { width: whole.width, top: Math.max(whole.top, frame.top), bottom: Math.min(whole.bottom, frame.bottom) };
    const content = element.querySelector(':scope > .data-panel-content:not([hidden]), :scope > .data-panel-page > .data-panel-content:not([hidden])');
    // Below a log's own toolbar, which resumes it.
    const room = (content?.querySelector('.records-log-scroller') ?? content)?.getBoundingClientRect();
    const start = Math.min(Math.max(outer.top, room?.top ?? outer.top), outer.bottom);
    const height = outer.bottom - start;
    const wide = outer.width >= WIDE;
    const line = inSight()?.getBoundingClientRect() ?? null;
    // The sheet takes the half with less of the row in it, or of the first line of one higher than a half.
    const top = !wide && line !== null && line.top + (line.height > height / 2 ? LINE : line.height) / 2 > start + height / 2;
    setBox((before) => {
      const next = { wide, height, top: stays && before !== null ? before.top : top };
      return before?.wide === wide && before.height === height && before.top === next.top ? before : next;
    });
  }, [inSight, panel]);
  // A log's line has no focus to show which one it is. It is marked, and scrolled into sight, before the
  // sheet looks for it.
  useLayoutEffect(mark);
  useLayoutEffect(() => unmark, [unmark]);
  useLayoutEffect(() => measure(), [measure, opening]);
  useEffect(() => {
    const element = panel.current;
    if (element === null) return;
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(() => measure());
    const resized = () => measure();
    observer?.observe(element);
    const frame = frameOf(element);
    if (frame !== null) observer?.observe(frame);
    // The reader's scroll doesn't move the sheet to the other half.
    const scrolled = () => measure(true);
    frame?.addEventListener('scroll', scrolled);
    window.addEventListener('resize', resized);
    return () => {
      observer?.disconnect();
      frame?.removeEventListener('scroll', scrolled);
      window.removeEventListener('resize', resized);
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
            <button type="button" className="popup-close" aria-label="Close" title="Close" onClick={() => {
              ignoreDoubleClick();
              onClose();
            }}>×</button>
            {step !== null && (
              <span className="record-sheet-steps">
                <button type="button" aria-disabled={step.first} onClick={() => step.by(-1)}>Previous</button>
                <button type="button" aria-disabled={step.last} onClick={() => step.by(1)}>Next</button>
              </span>
            )}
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

function RecordMenu({ at, x, y, onShow, onClose }: Menu & { onShow: () => void; onClose: () => void }) {
  const root = useRef<HTMLDivElement>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const close = useRef(onClose);
  close.current = onClose;
  useLayoutEffect(() => {
    const element = root.current!;
    const before = document.activeElement;
    const { width, height } = element.getBoundingClientRect();
    element.style.left = `${Math.max(EDGE, Math.min(x, window.innerWidth - width - EDGE))}px`;
    element.style.top = `${Math.max(EDGE, Math.min(y, window.innerHeight - height - EDGE))}px`;
    element.querySelector('button')!.focus({ preventScroll: true });
    const leave = (event: Event) => {
      if (event.type === 'blur' || !element.contains(event.target as Node)) close.current();
    };
    window.addEventListener('pointerdown', leave, true);
    window.addEventListener('scroll', leave, true);
    window.addEventListener('blur', leave);
    window.addEventListener('resize', leave);
    return () => {
      window.removeEventListener('pointerdown', leave, true);
      window.removeEventListener('scroll', leave, true);
      window.removeEventListener('blur', leave);
      window.removeEventListener('resize', leave);
      if (element.contains(document.activeElement) && before instanceof HTMLElement) before.focus({ preventScroll: true });
    };
  }, [x, y]);
  return (
    <div className="record-menu" role="menu" aria-label={recordName(at.record, at.index)} tabIndex={-1} ref={root}
      onContextMenu={(event) => event.preventDefault()}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Escape' || event.key === 'Tab') onClose();
        else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
          const items = [...event.currentTarget.querySelectorAll('button')];
          items[items[0] === document.activeElement ? 1 : 0]?.focus();
        } else return;
        event.preventDefault();
      }}
    >
      <button type="button" role="menuitem" onClick={(event) => {
        if (event.detail > 1) return;
        ignoreDoubleClick();
        onShow();
        onClose();
      }}>Show all fields</button>
      <button type="button" role="menuitem" onClick={(event) => {
        if (event.detail > 1) return;
        ignoreDoubleClick();
        void copyJson(at.record).then((said) => said === 'Copied' ? close.current() : setFailed(said));
      }}>Copy as JSON</button>
      {failed !== null && <p role="alert">{failed}</p>}
    </div>
  );
}
