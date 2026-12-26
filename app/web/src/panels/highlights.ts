/** Marks in drawn text that leave the document as it is (the CSS Custom Highlight API). */

/** The window's highlights, or null in a browser without them, where nothing is marked. */
export function highlights(): HighlightRegistry | null {
  const registry = typeof CSS === 'undefined' ? undefined : (CSS as { highlights?: HighlightRegistry }).highlights;
  return typeof Highlight === 'undefined' || registry === undefined ? null : registry;
}

/** The names `panelComments.css` and `textChanges.css` style, under the find bar's, which have no priority below 0. */
const NAMES = { added: { name: 'combine-added', priority: -3 }, comment: { name: 'combine-comment', priority: -2 }, picked: { name: 'combine-comment-picked', priority: -1 } };
export type Tint = keyof typeof NAMES;

/** Each panel's ranges: a name has one highlight in the window, and several panels are on screen. */
const tinted: Record<Tint, Map<object, readonly AbstractRange[]>> = { added: new Map(), comment: new Map(), picked: new Map() };

/** Tints these ranges for `owner`, in place of the ones it had. */
export function tint(kind: Tint, owner: object, ranges: readonly AbstractRange[]): void {
  const marks = highlights();
  const all = tinted[kind];
  if (ranges.length === 0 && !all.has(owner)) return;
  if (ranges.length === 0) all.delete(owner);
  else all.set(owner, ranges);
  if (marks === null) return;
  const { name, priority } = NAMES[kind];
  if (all.size === 0) {
    marks.delete(name);
    return;
  }
  const mark = new Highlight();
  for (const ranges of all.values()) for (const range of ranges) mark.add(range);
  mark.priority = priority;
  marks.set(name, mark);
}
