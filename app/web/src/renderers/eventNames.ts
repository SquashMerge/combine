/**
 * The terminals' names in the Events panel's lines. A name leads to its terminal while the space lists
 * it, which changes without the lines being drawn again, so the panel sets that here. Nothing here
 * takes the focus: only the user's arrow keys move it, from one name to another.
 */
export const TERMINAL_ATTRIBUTE = 'data-event-terminal';
export const INSTANCE_ATTRIBUTE = 'data-event-instance';

/** The terminals a name can lead to: the space's own, and the backend instance they are of. */
export interface TerminalsHere {
  instance: string | null;
  ids: ReadonlySet<string>;
}

const names = (root: Element): HTMLElement[] => [...root.querySelectorAll<HTMLElement>(`[${TERMINAL_ATTRIBUTE}]`)];
const isLink = (name: Element): boolean => name.getAttribute('role') === 'link';

/** By instance too: another one may give a line's ID to another terminal, while the line is still shown. */
const isHere = (name: Element, { instance, ids }: TerminalsHere): boolean =>
  instance !== null && name.getAttribute(INSTANCE_ATTRIBUTE) === instance && ids.has(name.getAttribute(TERMINAL_ATTRIBUTE)!);

/** Makes a link of each name whose terminal is one of `terminals`, and plain text of every other. Also called when a name gets the focus. */
export function linkEventNames(root: Element, terminals: TerminalsHere): void {
  const all = names(root);
  for (const name of all) {
    if (isHere(name, terminals)) {
      name.setAttribute('role', 'link');
      name.title = 'Go to this terminal';
    } else {
      name.removeAttribute('role');
      name.removeAttribute('title');
    }
  }
  // One stop for the Tab key: the name with the focus, else the newest.
  const links = all.filter(isLink);
  const stop = all.find((name) => name === document.activeElement) ?? links[links.length - 1];
  for (const name of all) {
    if (name === stop) name.tabIndex = 0;
    else if (isLink(name)) name.tabIndex = -1;
    else name.removeAttribute('tabindex');
  }
}

/** The terminal of the name a press or a key is on, if it leads to one of `terminals`. */
export function eventTerminalAt(target: EventTarget | null, terminals: TerminalsHere): string | null {
  const name = target instanceof Element ? target.closest(`[${TERMINAL_ATTRIBUTE}]`) : null;
  return name !== null && isLink(name) && isHere(name, terminals) ? name.getAttribute(TERMINAL_ATTRIBUTE) : null;
}

/** Moves the focus from the name that has it to the one above (-1) or below (1). False when it has none. */
export function moveEventName(root: Element, by: -1 | 1): boolean {
  const all = names(root);
  const from = all.findIndex((name) => name === document.activeElement);
  if (from < 0) return false;
  for (let at = from + by; at >= 0 && at < all.length; at += by) {
    if (!isLink(all[at]!)) continue;
    all[at]!.focus();
    break;
  }
  return true;
}
