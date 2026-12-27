/** What a drawn root shows, and how it shows a newer result where it stands. One of each kind of drawing. */
interface InPlace {
  kind: string;
  drawing: unknown;
  update(next: unknown): void;
  /** Ends the drawing, which has left the page or never came to it. */
  dispose(): void;
}

const roots = new WeakMap<Element, InPlace>();

export function registerInPlace<T>(root: Element, kind: string, drawing: T, update: (next: T) => void, dispose: () => void): void {
  roots.set(root, { kind, drawing, update: update as (next: unknown) => void, dispose });
}

const rootIn = (parent: ParentNode): Element | null => parent.querySelector('.combine-records > *');

/** To be called on what is drawn before it is taken away, and on a draw that isn't shown. */
export function disposeInPlace(parent: ParentNode | null): void {
  const root = parent === null ? null : rootIn(parent);
  if (root === null) return;
  roots.get(root)?.dispose();
  roots.delete(root);
}

/**
 * Shows a newer draw in the one a panel's content shows, which keeps what is open, the scroll and the
 * focus, and ends the newer one. False when either can't or they differ in kind, and the content is to be
 * replaced.
 */
export function adoptInPlace(content: ParentNode, fragment: ParentNode): boolean {
  const [now, next] = [content, fragment].map((parent) => {
    const root = rootIn(parent);
    return root === null ? undefined : roots.get(root);
  });
  if (now === undefined || next === undefined || now.kind !== next.kind) return false;
  now.update(next.drawing);
  disposeInPlace(fragment);
  return true;
}
