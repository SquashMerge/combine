/**
 * The texts of an issue or a pull request that a View draws (#515). A list draws only the rows near its
 * view, so the whole record's texts are kept here, drawn or not. A text that can be told from every
 * other one has one element for as long as its words are the same, whichever result draws it: a newer
 * one leaves its nodes, and what is selected in them.
 */
import { createContext } from 'react';
import { flushSync } from 'react-dom';
import { isKnown } from '../../model/itemTexts';
import type { BlockLines } from '../../model/render';
import type { BoundAbout } from './binder';

/** One text of the record. */
export interface ViewText {
  /** Its node's path in the View. */
  path: string;
  about: BoundAbout;
  /** It can be told from every other text. */
  known: boolean;
  /** The drawn text, in the page only while its row is. */
  root: Element;
  lines: readonly BlockLines[];
}

export interface DrawnMarkdown {
  fragment: DocumentFragment;
  lines: readonly BlockLines[];
}

type Selected = Parameters<Selection['setBaseAndExtent']>;

/**
 * Whether nothing after `page` is selected. A triple click on the last block ends the selection at the
 * start of what comes next, past what can't be selected.
 */
export function endsWith(page: Element, { endContainer, endOffset }: AbstractRange): boolean {
  if (page.contains(endContainer)) return true;
  const after = document.createRange();
  after.setStartAfter(page);
  if (after.comparePoint(endContainer, endOffset) < 0) return false;
  after.setEnd(endContainer, endOffset);
  return after.toString() === '';
}

/** The selection, if it is in `root` alone. */
function selectedIn(root: Element): Selected | null {
  const selection = document.getSelection();
  if (selection === null || selection.rangeCount === 0 || selection.isCollapsed) return null;
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  if (anchorNode === null || focusNode === null) return null;
  const range = selection.getRangeAt(0);
  if (!root.contains(range.startContainer) || !endsWith(root, range)) return null;
  const end = (node: Node, offset: number): [Node, number] => (root.contains(node) ? [node, offset] : [root, root.childNodes.length]);
  return [...end(anchorNode, anchorOffset), ...end(focusNode, focusOffset)];
}

const NONE: readonly ViewText[] = [];

const sameTexts = (a: readonly ViewText[], b: readonly ViewText[]): boolean => a.length === b.length && a.every((text, at) => {
  const other = b[at]!;
  return text.path === other.path && text.root === other.root && text.known === other.known
    && text.about.author === other.about.author && text.about.url === other.about.url;
});

export class ViewTexts {
  private kept: ReadonlyMap<string, Pick<ViewText, 'root' | 'lines'>> = new Map();
  private shown = NONE;
  /** What was shown last, which the next draw may show again. */
  private last = NONE;
  /** What was selected and what had the focus in a text that has just left the page. */
  private readonly held = new Map<Element, { selected: Selected | null; focused: HTMLElement | null }>();
  private readonly lists = new Map<string, (index: number) => void>();
  private readonly listeners = new Set<() => void>();

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  /** The texts of the record on screen, in the order of the View. */
  current = (): readonly ViewText[] => this.shown;

  /** The texts a View is about to draw. */
  prepare(inputs: readonly { path: string; text: string; about: BoundAbout }[], drawn: ReadonlyMap<string, DrawnMarkdown>): readonly ViewText[] {
    const abouts = inputs.map(({ about }) => about);
    const kept = new Map(this.kept);
    const texts = inputs.map(({ path, text, about }): ViewText => {
      const { fragment, lines } = drawn.get(path)!;
      const make = () => ({ root: (fragment.firstElementChild ?? document.createElement('div')).cloneNode(true) as Element, lines });
      if (!isKnown(about, abouts)) return { path, about, known: false, ...make() };
      const key = JSON.stringify([about.part, about.id, text]);
      const held = kept.get(key) ?? make();
      kept.set(key, held);
      return { path, about, known: true, ...held };
    });
    this.kept = kept;
    return texts;
  }

  /** These are on screen until the returned call. */
  show(texts: readonly ViewText[]): () => void {
    const same = sameTexts(this.last, texts) ? this.last : texts;
    this.last = same;
    const roots = new Set(same.map(({ root }) => root));
    this.kept = new Map([...this.kept].filter(([, { root }]) => roots.has(root)));
    this.set(same);
    return () => {
      if (this.shown === same) this.set(NONE);
    };
  }

  private set(texts: readonly ViewText[]): void {
    if (this.shown === texts) return;
    this.shown = texts;
    for (const listener of [...this.listeners]) listener();
  }

  /** Puts a text into the page until the returned call. One that goes on in a newer draw keeps its selection and the focus. */
  attach(host: Element, root: Element): () => void {
    host.append(root);
    const { selected = null, focused = null } = this.held.get(root) ?? {};
    this.held.delete(root);
    // Never from where the user is now. The focus first: WebKit clears the selection as it moves.
    if (document.activeElement === null || document.activeElement === document.body) focused?.focus({ preventScroll: true });
    if (selected !== null) document.getSelection()?.setBaseAndExtent(...selected);
    return () => {
      if (root.parentNode !== host) return;
      const { activeElement } = document;
      this.held.set(root, {
        selected: selectedIn(root), focused: activeElement instanceof HTMLElement && root.contains(activeElement) ? activeElement : null,
      });
      // A newer draw takes it up in this commit or not at all.
      queueMicrotask(() => this.held.delete(root));
      root.remove();
    };
  }

  /** The list at `path` can bring a row into its view, until the returned call. */
  list(path: string, bring: (index: number) => void): () => void {
    this.lists.set(path, bring);
    return () => {
      if (this.lists.get(path) === bring) this.lists.delete(path);
    };
  }

  /** Has the lists around a text draw its row. */
  bring({ path }: Pick<ViewText, 'path'>): void {
    for (const row of path.matchAll(/\/items\/(\d+)\/item/g)) {
      const list = this.lists.get(path.slice(0, row.index));
      if (list !== undefined) flushSync(() => list(Number(row[1])));
    }
  }
}

/** Given to a View whose texts can be commented on. */
export const ViewTextsContext = createContext<ViewTexts | undefined>(undefined);
