/** The files of a list of diffs as a tree beside it. It never moves the list but on a click or a key. */
import { memo, useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent, RefObject } from 'react';
import type { BoundDiff } from './binder';
import { commentsLabel } from './diffComments';
import type { FileCards } from './diffComments';
import { absentText, CHEVRON_FOLDED, CHEVRON_OPEN, CommentCount, countsOf, DiffIcon, fileLabel, isAbsent, isRename, isUnsent, isViewed, ReviewCount, ViewedIcon } from './diffList';
import { treeRows } from './diffTreeRows';
import type { TreeRow } from './diffTreeRows';
import { openThreads, reviewsLabel } from './reviewThreads';
import { giveBackFocus } from './viewEvents';

/** As the stylesheet sets it: the tree scrolls by it without measuring. */
const ROW_HEIGHT = 24;
const INDENT = 12;
/** Rows are drawn this many at a time, and as many past each edge of the view. */
const STEP = 20;

/** Under this the panel has no tree. */
export const TREE_WIDTH = 720;
/** From this two columns still fit beside the tree, which then opens by itself. */
export const TREE_BESIDE_WIDTH = 1_149;

export function showsTree(choice: 'shown' | 'hidden' | undefined, width: number): boolean {
  return width >= TREE_WIDTH && (choice === undefined ? width >= TREE_BESIDE_WIDTH : choice === 'shown');
}

const Row = memo(function Row({ row, at, node, current, viewed, active, comments, waiting, viewable }: {
  row: TreeRow;
  at: number;
  node: BoundDiff | undefined;
  /** It is the file being read, or the collapsed folder that file is in. */
  current: boolean;
  /** There is a file to view: a folder can hold only files that aren't in the diff. */
  viewable: boolean;
  /** The file is viewed, or every file of the diff under the folder is. */
  viewed: boolean;
  /** The tree's tab stop. */
  active: boolean;
  /** The file's comments that aren't finished, and whether one waits for an answer. */
  comments: number;
  waiting: boolean;
}) {
  const { additions, deletions } = node === undefined ? {} : countsOf(node);
  const folder = row.type === 'folder' ? row : null;
  const absent = node !== undefined && isAbsent(node);
  const open = node === undefined ? 0 : openThreads(node);
  const title = folder !== null ? folder.path : node === undefined ? undefined : [
    node.path, absent ? absentText(node!)
      : [node.status, isRename(node) ? `from ${node.old_path}` : undefined].filter(Boolean).join(' '),
  ].filter(Boolean).join('\n');
  return (
    <div
      role="treeitem"
      className="combine-view__diff-tree-row"
      data-tree-key={row.key}
      aria-level={row.level}
      aria-posinset={row.position}
      aria-setsize={row.size}
      aria-expanded={folder === null ? undefined : !folder.collapsed}
      aria-current={current ? 'true' : undefined}
      aria-label={node === undefined ? row.name : fileLabel(node, false, viewed, row.name,
        [reviewsLabel(open), commentsLabel(comments, waiting)].filter(Boolean).join(', '))}
      title={title}
      tabIndex={active ? 0 : -1}
      style={{ top: at * ROW_HEIGHT, paddingInlineStart: 4 + (row.level - 1) * INDENT }}
    >
      <span className="combine-view__diff-tree-fold">
        {folder !== null && <DiffIcon d={folder.collapsed ? CHEVRON_FOLDED : CHEVRON_OPEN} />}
      </span>
      <span className="combine-view__diff-tree-label">
        <span className="combine-view__diff-tree-name">{row.name}</span>
        {(additions !== undefined || deletions !== undefined) && (
          <span className="combine-view__diff-tree-counts">
            {additions !== undefined && <span className="combine-view__diff-additions">{`+${additions}`}</span>}
            {deletions !== undefined && <span className="combine-view__diff-deletions">{`−${deletions}`}</span>}
          </span>
        )}
      </span>
      {open > 0 && <ReviewCount open={open} />}
      {comments > 0 && <CommentCount count={comments} waiting={waiting} />}
      {!absent && node?.status && <span className="combine-view__diff-type">{node.status.slice(0, 1).toUpperCase()}</span>}
      {absent ? <span className="combine-view__diff-viewed" /> : folder === null ? (
        <button type="button" className="combine-view__diff-viewed" aria-label="Viewed" aria-pressed={viewed}
          title={viewed ? 'Mark as not viewed' : 'Mark as viewed'} tabIndex={-1}>
          <ViewedIcon viewed={viewed} />
        </button>
      ) : folder.collapsed && !viewed && viewable && (
        <span className="combine-view__diff-viewed" data-unviewed="true"><ViewedIcon viewed={false} /></span>
      )}
    </div>
  );
});

export const DiffTree = memo(function DiffTree({ files, cards, viewed, collapsed, current, held, refocus, onCollapse, onShow, onView }: {
  /** The list's files; null and a file without a path have no row. */
  files: readonly (BoundDiff | null)[];
  /** The comments of each file that has some. */
  cards: ReadonlyMap<BoundDiff, FileCards>;
  viewed: ReadonlySet<string>;
  /** The collapsed folders' paths, which the list keeps while the tree is hidden. */
  collapsed: ReadonlySet<string>;
  /** The file being read. */
  current: number;
  /** Set while the tree has the focus, so the list can take it if the tree goes. */
  held: RefObject<boolean>;
  /** The row the focus was on in the tree this one replaces. */
  refocus?: string | undefined;
  onCollapse(path: string, collapsed: boolean): void;
  onShow(index: number): void;
  onView(index: number): void;
}) {
  const tree = useRef<HTMLDivElement>(null);
  const rows = useMemo(() => treeRows(
    files.flatMap((file, index) => (file?.path ? [{ index, path: file.path }] : [])), collapsed,
  ), [files, collapsed]);
  const seen = useMemo(() => files.map((file) => file !== null && isViewed(viewed, file)), [files, viewed]);
  /** The row with the focus. Without one, Tab arrives at the file being read. */
  const [focused, setFocused] = useState<string | null>(null);
  const currentRow = rows.findIndex((row) => (row.type === 'file' ? row.index === current
    : row.collapsed && row.files.includes(current)));
  const focusedRow = focused === null ? -1 : rows.findIndex((row) => row.key === focused);
  const activeRow = focusedRow !== -1 ? focusedRow : Math.max(0, currentRow);

  /** The rows drawn: those in view and the tab stop, so a thousand files cost no more than a few. */
  const [drawn, setDrawn] = useState({ from: 0, to: 2 * STEP });
  const showOwed = useRef(() => {});
  const readView = useCallback(() => {
    const host = tree.current;
    if (host === null || host.clientHeight === 0) return;
    const from = Math.max(0, Math.floor(host.scrollTop / ROW_HEIGHT / STEP) - 1) * STEP;
    const to = (Math.ceil((host.scrollTop + host.clientHeight) / ROW_HEIGHT / STEP) + 1) * STEP;
    setDrawn((old) => (old.from === from && old.to === to ? old : { from, to }));
  }, []);
  useLayoutEffect(() => {
    readView();
    if (tree.current === null || typeof ResizeObserver === 'undefined') return;
    const resize = new ResizeObserver(() => {
      readView();
      showOwed.current();
    });
    resize.observe(tree.current);
    return () => resize.disconnect();
  }, [readView]);

  /** Scrolls the tree alone, and only as far as the row needs. */
  const reveal = useCallback((at: number) => {
    const host = tree.current;
    if (host === null || host.clientHeight === 0 || at < 0) return;
    const top = Math.max(at * ROW_HEIGHT + ROW_HEIGHT - host.clientHeight, Math.min(host.scrollTop, at * ROW_HEIGHT));
    if (top === host.scrollTop) return;
    host.scrollTop = top;
    readView();
  }, [readView]);
  /** The current row changed while the tree was hidden, so it is shown once the tree has a height. */
  const owed = useRef(false);
  useLayoutEffect(() => {
    showOwed.current = () => {
      if (!owed.current || !tree.current?.clientHeight) return;
      owed.current = false;
      reveal(currentRow);
    };
  });
  useLayoutEffect(() => {
    owed.current = true;
    showOwed.current();
  }, [current, reveal]);

  /** A row to focus at the next draw, since it wasn't drawn. */
  const wanted = useRef<{ key: string; back: boolean } | null>(null);
  function focusRow(at: number, back = false): void {
    const key = rows[at]?.key;
    if (key === undefined) return;
    reveal(at);
    const element = [...tree.current?.querySelectorAll<HTMLElement>('[role="treeitem"]') ?? []]
      .find((each) => each.dataset.treeKey === key);
    if (element !== undefined) {
      if (back) giveBackFocus(element);
      else element.focus({ preventScroll: true });
    } else if (wanted.current?.key !== key) {
      wanted.current = { key, back };
      setFocused(key);
    }
  }
  useLayoutEffect(() => {
    if (wanted.current !== null) {
      const { key, back } = wanted.current;
      focusRow(rows.findIndex((row) => row.key === key), back);
      wanted.current = null;
    } else if (held.current && focused !== null && focusedRow === -1 && document.activeElement === document.body) {
      // The focused row went with its file: the tab stop takes the focus.
      focusRow(activeRow);
    }
  });

  useLayoutEffect(() => {
    if (refocus === undefined || document.activeElement !== document.body) return;
    const at = rows.findIndex((row) => row.key === refocus);
    focusRow(at === -1 ? activeRow : at, true);
  }, [refocus]);

  const rowOf = (target: EventTarget): number => {
    const element = target instanceof Element ? target.closest('[role="treeitem"]') : null;
    return element === null ? -1 : rows.findIndex((row) => row.key === (element as HTMLElement).dataset.treeKey);
  };

  function press(row: TreeRow): void {
    if (row.type === 'folder') onCollapse(row.path, !row.collapsed);
    else onShow(row.index);
  }

  function clicked(event: MouseEvent<HTMLElement>): void {
    const at = rowOf(event.target);
    const row = rows[at];
    if (row === undefined) return;
    focusRow(at);
    if (row.type === 'file' && (event.target as Element).closest('button') !== null) onView(row.index);
    else press(row);
  }

  function keyed(event: KeyboardEvent<HTMLElement>): void {
    if (event.defaultPrevented || event.ctrlKey || event.altKey || event.shiftKey || event.metaKey
      || event.nativeEvent.isComposing) return;
    const at = rowOf(event.target);
    const row = rows[at];
    if (row === undefined) return;
    const folder = row.type === 'folder' ? row : null;
    let to: number | null = null;
    switch (event.key.length === 1 ? event.key.toLowerCase() : event.key) {
      case 'ArrowDown': to = at + 1; break;
      case 'ArrowUp': to = at - 1; break;
      case 'Home': to = 0; break;
      case 'End': to = rows.length - 1; break;
      case 'ArrowRight':
        if (folder?.collapsed) onCollapse(folder.path, false);
        else if (folder !== null) to = at + 1;
        break;
      case 'ArrowLeft':
        if (folder !== null && !folder.collapsed) onCollapse(folder.path, true);
        else to = row.parent;
        break;
      case 'Enter':
      case ' ': if (!event.repeat) press(row); break;
      case 'v': if (!event.repeat && row.type === 'file') onView(row.index); break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    if (to !== null && to >= 0 && to < rows.length) focusRow(to);
  }

  return (
    <div className="combine-view__diff-tree" role="tree" aria-label="Changed files" ref={tree}
      onClick={clicked} onKeyDown={keyed} onScroll={readView}
      onFocus={(event) => {
        held.current = true;
        const row = rows[rowOf(event.target)];
        if (row !== undefined) setFocused(row.key);
      }}
      onBlur={(event) => {
        // A row removed while focused isn't a blur of anyone's.
        if (event.currentTarget.contains(event.relatedTarget) || !event.target.isConnected) return;
        // Another window is in front: the row keeps the focus, so it must stay drawn.
        if (document.activeElement === event.target) return;
        held.current = false;
        setFocused(null);
      }}>
      <div className="combine-view__diff-tree-rows" role="presentation" style={{ height: rows.length * ROW_HEIGHT }}>
      {rows.map((row, at) => {
        if ((at < drawn.from || at >= drawn.to) && at !== activeRow) return null;
        const node = row.type === 'file' ? files[row.index]! : undefined;
        const on = node === undefined ? undefined : cards.get(node);
        const inDiff = (row.type === 'file' ? [row.index] : row.files).filter((index) => !isAbsent(files[index]!) && !isUnsent(files[index]!));
        return (
          <Row key={row.key} row={row} at={at} node={node}
            current={at === currentRow} active={at === activeRow} comments={on?.count ?? 0} waiting={on?.waiting === true}
            viewable={inDiff.length > 0} viewed={inDiff.length > 0 && inDiff.every((index) => seen[index])} />
        );
      })}
      </div>
    </div>
  );
});
