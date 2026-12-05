import { displayCell } from '../../model/records';
import type { Column } from '../../model/records';
import { EMPTY_VALUE, VALUE_LIST_MAX, offersContains } from '../../model/tableView';
import type { ValueList } from '../../model/tableView';
import { el, stateNode } from './dom';

interface MountOptions {
  /** The table root the popover sits in. */
  root: HTMLElement;
  node: HTMLElement;
  opener: HTMLElement;
  /** The popover is to go; `restoreFocus` says the user pressed Escape inside it. */
  onDismiss: (restoreFocus: boolean) => void;
}

interface Mounted {
  setOpener: (opener: HTMLElement) => void;
  /** Runs `change` without a focus that moves inside it closing the popover. */
  quietly: (change: () => void) => void;
  dispose: () => void;
}

/**
 * Puts `node` in the table root under its opener, clamped to the root's width, and dismisses it on
 * a pointer press outside it and its opener, on focus leaving for another element, and on Escape.
 * Escape is only swallowed when the focus is inside.
 */
function mountPopover({ root, node, opener: first, onDismiss }: MountOptions): Mounted {
  let opener = first;
  let quiet = false;
  node.classList.add('records-popover');
  root.append(node);

  function place(): void {
    const rootBox = root.getBoundingClientRect();
    const openerBox = opener.getBoundingClientRect();
    const room = Math.max(0, root.clientWidth - node.offsetWidth);
    node.style.left = `${Math.max(0, Math.min(openerBox.left - rootBox.left, room))}px`;
    node.style.top = `${Math.max(0, openerBox.bottom - rootBox.top)}px`;
  }
  place();

  const outside = (target: EventTarget | null): boolean =>
    target instanceof Node && !node.contains(target) && !opener.contains(target);
  const onPointerDown = (event: Event): void => {
    if (outside(event.target)) onDismiss(false);
  };
  const onDocumentKey = (event: KeyboardEvent): void => {
    if (event.key === 'Escape' && !event.defaultPrevented) onDismiss(false);
  };
  const onNodeKey = (event: KeyboardEvent): void => {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    event.stopPropagation();
    onDismiss(true);
  };
  const onFocusOut = (event: FocusEvent): void => {
    if (!quiet && outside(event.relatedTarget)) onDismiss(false);
  };
  document.addEventListener('pointerdown', onPointerDown, true);
  document.addEventListener('keydown', onDocumentKey);
  node.addEventListener('keydown', onNodeKey);
  node.addEventListener('focusout', onFocusOut);

  return {
    setOpener(next) {
      opener = next;
      place();
    },
    quietly(change) {
      quiet = true;
      try {
        change();
      } finally {
        quiet = false;
      }
    },
    dispose() {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('keydown', onDocumentKey);
      node.remove();
    },
  };
}

/** What the filter popover shows. */
export interface FilterData {
  list: ValueList;
  contains: string;
}

interface FilterPopoverOptions {
  root: HTMLElement;
  opener: HTMLElement;
  column: Column;
  data: FilterData;
  /** Move the focus into the popover; set only when it was already inside the table. */
  focusIn: boolean;
  onToggle: (value: string) => void;
  onContains: (text: string) => void;
  onClear: () => void;
  onDismiss: (restoreFocus: boolean) => void;
}

export interface FilterPopover {
  readonly columnId: string;
  /** Shows new data in place: the list node, its scroll and the focused option stay. */
  update: (data: FilterData) => void;
  setOpener: (opener: HTMLElement) => void;
  hasFocus: () => boolean;
  dispose: () => void;
}

/** A column's filter: a Contains box where offered, a multi-select value list and Clear. */
export function openFilterPopover(options: FilterPopoverOptions): FilterPopover {
  const { root, column, onToggle, onContains, onClear } = options;
  const label = displayCell(column.label);
  const node = el('div', 'records-popover-filter');
  node.setAttribute('role', 'dialog');
  node.setAttribute('aria-label', `Filter ${label}`);

  let input: HTMLInputElement | null = null;
  if (offersContains(column.kind)) {
    input = el('input', 'records-popover-contains');
    input.type = 'search';
    input.placeholder = 'Contains';
    input.setAttribute('aria-label', `${label} contains`);
    input.dataset.focusId = `contains:${column.id}`;
    input.addEventListener('input', () => onContains((input as HTMLInputElement).value));
    node.append(input);
  }

  const list = el('ul', 'records-values');
  list.setAttribute('role', 'listbox');
  list.setAttribute('aria-multiselectable', 'true');
  list.setAttribute('aria-label', `${label} values`);
  const none = el('p', 'records-values-more', 'No values');
  const more = el('p', 'records-values-more');
  const clear = el('button', 'records-popover-clear', 'Clear');
  clear.type = 'button';
  clear.setAttribute('aria-label', `Clear the ${label} filter`);
  clear.addEventListener('click', onClear);
  node.append(list, none, more, clear);

  let choices: { value: string; node: HTMLElement }[] = [];
  let current: string | null = null;

  function optionFor(target: EventTarget | null): { value: string; node: HTMLElement } | undefined {
    return choices.find((choice) => choice.node === target || choice.node.contains(target as Node));
  }

  function focusChoice(index: number): void {
    const choice = choices[Math.max(0, Math.min(choices.length - 1, index))];
    if (choice === undefined) return;
    for (const other of choices) other.node.tabIndex = other === choice ? 0 : -1;
    current = choice.value;
    choice.node.focus();
  }

  list.addEventListener('click', (event) => {
    const choice = optionFor(event.target);
    if (choice === undefined) return;
    current = choice.value;
    onToggle(choice.value);
  });
  list.addEventListener('keydown', (event) => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const at = choices.findIndex((choice) => choice.node === document.activeElement);
    if (at < 0) return;
    switch (event.key) {
      case 'ArrowDown':
        focusChoice(at + 1);
        break;
      case 'ArrowUp':
        focusChoice(at - 1);
        break;
      case 'Home':
        focusChoice(0);
        break;
      case 'End':
        focusChoice(choices.length - 1);
        break;
      case ' ':
      case 'Enter':
        current = (choices[at] as { value: string }).value;
        onToggle(current);
        break;
      default:
        return;
    }
    event.preventDefault();
  });

  const mounted = mountPopover({
    root,
    node,
    opener: options.opener,
    onDismiss: options.onDismiss,
  });

  function render(data: FilterData): void {
    const hadFocus = list.contains(document.activeElement);
    const scrollTop = list.scrollTop;
    const heldValue = choices.find((choice) => choice.node === document.activeElement)?.value;
    if (heldValue !== undefined) current = heldValue;
    const { entries, total } = data.list;
    if (!entries.some((entry) => entry.value === current)) current = entries[0]?.value ?? null;
    mounted.quietly(() => {
      choices = entries.map((entry) => {
        const option = el('li', 'records-value');
        option.setAttribute('role', 'option');
        option.setAttribute('aria-selected', String(entry.selected));
        option.tabIndex = entry.value === current ? 0 : -1;
        const check = el('span', 'records-value-check', entry.selected ? '✓' : '');
        check.setAttribute('aria-hidden', 'true');
        option.append(check);
        if (entry.state !== null) option.append(stateNode(entry.state));
        else if (entry.value === '') option.append(el('span', 'records-value-empty', EMPTY_VALUE));
        else option.append(el('span', 'records-value-text', entry.value));
        option.append(el('span', 'records-value-count', String(entry.count)));
        return { value: entry.value, node: option };
      });
      list.replaceChildren(...choices.map((choice) => choice.node));
      list.scrollTop = scrollTop;
      if (hadFocus) {
        const held = choices.find((choice) => choice.value === current) ?? choices[0];
        held?.node.focus();
      }
    });
    none.hidden = entries.length > 0;
    more.textContent = total > entries.length ? `Showing ${VALUE_LIST_MAX} of ${total} values.` : '';
    more.hidden = total <= entries.length;
    if (input !== null && input.value !== data.contains) input.value = data.contains;
  }
  render(options.data);

  if (options.focusIn) {
    if (input !== null) input.focus();
    else choices.find((choice) => choice.value === current)?.node.focus();
  }

  return {
    columnId: column.id,
    update: render,
    setOpener: mounted.setOpener,
    hasFocus: () => node.contains(document.activeElement),
    dispose: mounted.dispose,
  };
}
