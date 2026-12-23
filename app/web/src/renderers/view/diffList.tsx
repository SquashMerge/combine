/** What a list that draws diffs keeps for them, and what every diff on the page shares. */
import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { RefObject } from 'react';
import type { BoundDiff, BoundNode } from './binder';
import { CHUNK_ROWS, isLarge, lineCount, STEP_ROWS } from './diffModel';
import { ViewSitesContext } from './viewSites';

export const LINE_HEIGHT = 18;
export const HEADER_HEIGHT = 28;
export const RENAME_HEADER_HEIGHT = 46;
/** A file at least this wide has room for both paths of a rename on one header line. */
export const WIDE_WIDTH = 896;
const LABEL_LENGTH = 300;

export interface DiffFolds {
  /** Set by fold-all: how a file with no entry of its own starts. */
  all?: 'folded' | 'open';
  /** The steps a file has open, by path; 0 is folded. */
  files: ReadonlyMap<string, number>;
}

export const NO_FOLDS: DiffFolds = { files: new Map() };

/** A span in pixels. */
export interface Near {
  from: number;
  to: number;
}

export interface DiffRowValue {
  /** The row is the list's active one, whose controls are tab stops. */
  active: boolean;
  /** The row is a file the list folds by its keys, so its header button is no tab stop. */
  fileRow: boolean;
  /** The list's width in a list that fills its panel; null where a diff measures its own box. */
  width: number | null;
  /** The part of this row near the viewport, or null while the list has no height. */
  near: Near | null;
  folds: DiffFolds;
  setSteps(key: string, steps: number, file: HTMLElement): void;
  /** How far each file is scrolled sideways, for as long as the list is mounted. */
  sideways: Map<string, number>;
}

export const DiffRowContext = createContext<DiffRowValue | undefined>(undefined);

const counts = new WeakMap<BoundDiff, { lines: number; large: boolean }>();

export function sizeOf(node: BoundDiff): { lines: number; large: boolean } {
  let size = counts.get(node);
  if (size === undefined) {
    size = { lines: lineCount(node.patch), large: isLarge(node.patch) };
    counts.set(node, size);
  }
  return size;
}

/** The steps a file has open. A file without a path has no header, so it can't be folded. */
export function openSteps(folds: DiffFolds, key: string, node: BoundDiff): number {
  const kept = folds.files.get(key);
  if (!node.path) return Math.max(1, kept ?? 1);
  if (kept !== undefined) return kept;
  if (folds.all !== undefined) return folds.all === 'open' ? 1 : 0;
  return sizeOf(node).large ? 0 : 1;
}

export function isRename(node: BoundDiff): boolean {
  return !!node.path && !!node.old_path && node.old_path !== node.path;
}

export function headerHeight(node: BoundDiff, width: number): number {
  if (!node.path) return 0;
  return isRename(node) && width < WIDE_WIDTH ? RENAME_HEADER_HEIGHT : HEADER_HEIGHT;
}

/** The height of a file that isn't mounted: exact when folded, else from its line count. */
export function estimateHeight(node: BoundDiff, steps: number, width: number): number {
  const header = headerHeight(node, width);
  if (steps === 0) return header;
  return header + LINE_HEIGHT * Math.max(1, Math.min(sizeOf(node).lines, steps * STEP_ROWS));
}

export function fileLabel(node: BoundDiff, folded: boolean): string {
  const parts = [
    node.path,
    node.status?.toLowerCase(),
    node.additions === undefined ? undefined : `${node.additions} added`,
    node.deletions === undefined ? undefined : `${node.deletions} removed`,
    node.truncated ? 'partly loaded' : undefined,
    folded ? 'folded' : undefined,
  ];
  return parts.filter(Boolean).join(', ').slice(0, LABEL_LENGTH);
}

/** The diff a list item draws alone, bare or as the only child of a section. */
export function fileNodeOf(node: BoundNode): BoundDiff | null {
  if (node.node === 'diff') return node;
  const only = node.node === 'section' && node.children.length === 1 ? node.children[0] : undefined;
  return only?.node === 'diff' ? only : null;
}

/** The diffs a list item draws itself, with their node paths. A list inside it keeps its own. */
export function diffsIn(node: BoundNode, path: string): { node: BoundDiff; path: string }[] {
  if (node.node === 'diff') return [{ node, path }];
  if (node.node !== 'stack' && node.node !== 'row' && node.node !== 'section') return [];
  return node.children.flatMap((child, index) => diffsIn(child, `${path}/children/${index}`));
}

const isNode = (value: unknown): value is { node?: unknown; item?: unknown; children?: unknown } =>
  value !== null && typeof value === 'object';

/** Whether the View's root is a list of files, which fills its panel and has the toolbar. */
export function fillsPanel(view: unknown): boolean {
  if (!isNode(view) || view.node !== 'list') return false;
  let item = view.item;
  if (isNode(item) && item.node === 'section') {
    item = Array.isArray(item.children) && item.children.length === 1 ? (item.children[0] as unknown) : null;
  }
  return isNode(item) && item.node === 'diff';
}

/**
 * The part of a row within one viewport of the screen, in whole chunks, so most scroll events
 * change nothing. Null without a height, and empty for a row further off.
 */
export function nearWindow(top: number, height: number, rowTop: number, rowHeight: number): Near | null {
  if (height <= 0) return null;
  const from = top - height - rowTop;
  const to = top + 2 * height - rowTop;
  if (to <= 0 || from >= rowHeight) return { from: 0, to: 0 };
  const step = CHUNK_ROWS * LINE_HEIGHT;
  return { from: Math.max(0, Math.floor(from / step) * step), to: Math.ceil(to / step) * step };
}

/** How far down `ancestor` the element is laid out. */
export function offsetWithin(element: HTMLElement, ancestor: Element): number {
  let top = 0;
  for (let at: Element | null = element; at instanceof HTMLElement && at !== ancestor; at = at.offsetParent) {
    top += at.offsetTop || 0;
  }
  return top;
}

const NONE: readonly number[] = [];

/**
 * The numbers `attribute` gives the elements that hold the selection's two ends inside the host, so
 * they stay mounted while text is selected. What lies between the ends isn't kept.
 */
export function useSelectionEnds(
  host: RefObject<HTMLElement | null>, attribute: string, enabled: boolean,
): readonly number[] {
  const [held, setHeld] = useState(NONE);
  useEffect(() => {
    if (!enabled) return;
    const read = () => {
      const selection = document.getSelection();
      const element = host.current;
      const ends: number[] = [];
      if (selection !== null && element !== null && !selection.isCollapsed) {
        for (const node of [selection.anchorNode, selection.focusNode]) {
          let at = node instanceof Element ? node : node?.parentElement;
          // The outermost match is the host's own; a list inside a row numbers its rows too.
          let found: Element | null = null;
          while (at != null && at !== element) {
            if (at.hasAttribute(attribute)) found = at;
            at = at.parentElement;
          }
          if (at === element && found !== null) ends.push(Number(found.getAttribute(attribute)));
        }
      }
      setHeld((old) => {
        if (ends.length === 0) return old.length === 0 ? old : NONE;
        return old.length === ends.length && old.every((value, i) => value === ends[i]) ? old : ends;
      });
    };
    document.addEventListener('selectionchange', read);
    return () => document.removeEventListener('selectionchange', read);
  }, [host, attribute, enabled]);
  // With nothing to read, such as a folded file, nothing is held.
  return enabled ? held : NONE;
}

/** The selected part of each code cell, one line each: never a number, a sign or a note. */
function selectedCode(selection: Selection): string | null {
  // A selection that only passes over a diff, from outside it to outside it, is the browser's to copy.
  const inDiff = (node: Node | null) => (node instanceof Element ? node : node?.parentElement)
    ?.closest('.combine-view__diff') != null;
  if (selection.isCollapsed || selection.rangeCount === 0
    || !(inDiff(selection.anchorNode) || inDiff(selection.focusNode))) return null;
  const selected = selection.getRangeAt(0);
  const lines: string[] = [];
  for (const cell of document.querySelectorAll('.combine-view__diff-code')) {
    if (!selected.intersectsNode(cell)) continue;
    const part = document.createRange();
    part.selectNodeContents(cell);
    if (part.compareBoundaryPoints(Range.START_TO_START, selected) < 0) {
      part.setStart(selected.startContainer, selected.startOffset);
    }
    if (part.compareBoundaryPoints(Range.END_TO_END, selected) > 0) {
      part.setEnd(selected.endContainer, selected.endOffset);
    }
    const text = part.toString();
    // A selection that only touches the end of a line selects nothing of it.
    if (text !== '' || cell.textContent === '') lines.push(text);
  }
  return lines.length === 0 ? null : lines.join('\n');
}

function copyCode(event: ClipboardEvent): void {
  if (event.defaultPrevented || event.clipboardData === null) return;
  if (event.target instanceof Element && event.target.closest('input, textarea, [contenteditable="true"]')) return;
  const selection = document.getSelection();
  const text = selection === null ? null : selectedCode(selection);
  if (text === null) return;
  event.clipboardData.setData('text/plain', text);
  event.preventDefault();
}

let diffs = 0;

/** One listener for every diff on the page, since a selection can span several. */
export function useDiffCopy(): void {
  useEffect(() => {
    if (diffs === 0) document.addEventListener('copy', copyCode);
    diffs += 1;
    return () => {
      diffs -= 1;
      if (diffs === 0) document.removeEventListener('copy', copyCode);
    };
  }, []);
}

const FOLD_ALL = 'M1.5 7h11M4.5 1.75L7 4.25l2.5-2.5M4.5 12.25L7 9.75l2.5 2.5';
const UNFOLD_ALL = 'M1.5 7h11M4.5 4.25L7 1.75l2.5 2.5M4.5 9.75L7 12.25l2.5-2.5';

export function DiffIcon({ d }: { d: string }) {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.5"
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
      <path d={d} />
    </svg>
  );
}

/** The line above a list that fills its panel. The panel's status, if it has one, sits on it. */
export function DiffToolbar({ path, count, open, onFoldAll }: {
  path: string;
  count: number;
  /** A file is open, so the button folds. */
  open: boolean;
  onFoldAll(): void;
}) {
  const context = useContext(ViewSitesContext);
  const status = context?.root === path ? context.sites.status : undefined;
  const slot = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    if (slot.current !== null) return status?.attach(slot.current);
  }, [status]);
  const label = open ? 'Fold all files' : 'Unfold all files';
  return (
    <div className="combine-view__diff-toolbar">
      <span className="combine-view__diff-tally">
        <span className="combine-view__diff-count">{count === 1 ? '1 file' : `${count} files`}</span>
        <span className="combine-view__diff-status" ref={slot} data-loaded-copy="More files can be loaded." />
      </span>
      <button type="button" className="combine-view__diff-tool" aria-label={label} title={label} onClick={onFoldAll}>
        <DiffIcon d={open ? FOLD_ALL : UNFOLD_ALL} />
      </button>
    </div>
  );
}
