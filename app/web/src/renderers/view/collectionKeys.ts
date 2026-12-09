import { resolvePointer } from './binder';
import type { BoundNode } from './binder';
import type { ViewInteraction } from './viewInteraction';

const PREFIX_MS = 500;

export function createTypeAhead() {
  let prefix = '';
  let last = -Infinity;
  return {
    reset() { prefix = ''; last = -Infinity; },
    find(event: KeyboardEvent, active: number, count: number, text: (index: number) => string | undefined) {
      const { key, timeStamp } = event;
      if (event.ctrlKey || event.altKey || event.metaKey || event.repeat || event.isComposing
          || [...key].length !== 1 || /[\s\p{C}]/u.test(key)) return -1;
      const letter = key.toLowerCase();
      prefix = timeStamp - last < PREFIX_MS ? prefix + letter : letter;
      last = timeStamp;
      const search = () => {
        for (let step = 1; step <= count; step++) {
          const index = (active + step) % count;
          if (text(index)?.toLowerCase().startsWith(prefix)) return index;
        }
        return -1;
      };
      const match = search();
      if (match !== -1 || prefix === letter) return match;
      prefix = letter;
      return search();
    },
  };
}

export function firstCollectionText(node: BoundNode): string | undefined {
  if (node.node === 'text') return node.text;
  const children = node.node === 'stack' || node.node === 'row' || node.node === 'section'
    ? node.children : node.node === 'fields' ? node.fields.map(({ value }) => value) : [];
  for (const child of children) {
    const text = firstCollectionText(child);
    if (text !== undefined) return text;
  }
  return undefined;
}

export function sameSelectionValue(left: unknown, right: unknown): boolean {
  if (left === right) return true;
  if (typeof left !== 'object' || left === null || typeof right !== 'object' || right === null) return false;
  if (Array.isArray(left) || Array.isArray(right)) {
    return Array.isArray(left) && Array.isArray(right) && left.length === right.length
      && left.every((value, index) => sameSelectionValue(value, right[index]));
  }
  const a = left as Record<string, unknown>;
  const b = right as Record<string, unknown>;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length
    && keys.every((key) => Object.hasOwn(b, key) && sameSelectionValue(a[key], b[key]));
}

/** Presentation only. The host's intake, not this predicate, validates a selection write. */
export function matchesViewSelection(
  records: readonly unknown[], selection: ViewInteraction['selection'], at: string,
): boolean {
  if (selection?.held === undefined) return false;
  try {
    return sameSelectionValue(resolvePointer(records, at + selection.pointer), selection.held);
  } catch {
    return false;
  }
}
