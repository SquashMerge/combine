import { displayCell } from '../../model/records';
import type { Column } from '../../model/records';
import { COLUMN_NAME_MAX, EMPTY_VALUE, VALUE_LIST_MAX, offersContains } from '../../model/tableView';
import type { ValueList } from '../../model/tableView';
import { el, stateNode } from './dom';

/** A focus a refresh restores: it never scrolls, so the table and the list keep their scroll. */
const NO_SCROLL: FocusOptions = { preventScroll: true };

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
      node.remove();
    },
  };
}

/** What the filter popover shows. */
export interface FilterData {
  /** What the column is called in the view: its custom name, else its label. */
  name: string;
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
  /**
   * Shows new data in place: the list node, its scroll and the focused option stay. `column` is the
   * current draw's column under the same id; a new name (`data.name`) renames the controls, and a new
   * kind adds or removes the Contains box.
   */
  update: (column: Column, data: FilterData) => void;
  setOpener: (opener: HTMLElement) => void;
  hasFocus: () => boolean;
  dispose: () => void;
}

/** A column's filter: a Contains box where offered, a multi-select value list and Clear. */
export function openFilterPopover(options: FilterPopoverOptions): FilterPopover {
  const { root, column: first, onToggle, onContains, onClear } = options;
  const node = el('div', 'records-popover-filter');
  node.setAttribute('role', 'dialog');

  let input: HTMLInputElement | null = null;
  const list = el('ul', 'records-values');
  list.setAttribute('role', 'listbox');
  list.setAttribute('aria-multiselectable', 'true');
  const none = el('p', 'records-values-more', 'No values');
  const more = el('p', 'records-values-more');
  const clear = el('button', 'records-popover-clear', 'Clear');
  clear.type = 'button';
  clear.addEventListener('click', onClear);
  node.append(list, none, more, clear);

  /** Names the controls after the column's `shown` name, and adds or removes the Contains box as its kind offers it. */
  function label(column: Column, shown: string): void {
    const name = displayCell(shown);
    node.setAttribute('aria-label', `Filter ${name}`);
    list.setAttribute('aria-label', `${name} values`);
    clear.setAttribute('aria-label', `Clear the ${name} filter`);
    if (!offersContains(column.kind)) {
      input?.remove();
      input = null;
      return;
    }
    if (input === null) {
      const box = el('input', 'records-popover-contains');
      box.type = 'search';
      box.placeholder = 'Contains';
      box.dataset.focusId = `contains:${column.id}`;
      box.addEventListener('input', () => onContains(box.value));
      node.prepend(box);
      input = box;
    }
    input.setAttribute('aria-label', `${name} contains`);
  }
  label(first, options.data.name);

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

  /** The control the focus falls back to inside the dialog: the Contains box, an option, else Clear. */
  function fallback(): HTMLElement {
    return input ?? choices.find((choice) => choice.value === current)?.node ?? choices[0]?.node ?? clear;
  }

  function render(column: Column, data: FilterData): void {
    const inside = node.contains(document.activeElement);
    const hadFocus = list.contains(document.activeElement);
    const scrollTop = list.scrollTop;
    const heldValue = choices.find((choice) => choice.node === document.activeElement)?.value;
    if (heldValue !== undefined) current = heldValue;
    const { entries, total } = data.list;
    if (!entries.some((entry) => entry.value === current)) current = entries[0]?.value ?? null;
    mounted.quietly(() => {
      label(column, data.name);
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
        (held?.node ?? fallback()).focus(NO_SCROLL);
      } else if (inside && !node.contains(document.activeElement)) {
        // The focused control went with the column's old kind; keep the focus in the dialog.
        fallback().focus(NO_SCROLL);
      }
    });
    none.hidden = entries.length > 0;
    more.textContent = total > entries.length ? `Showing ${VALUE_LIST_MAX} of ${total} values.` : '';
    more.hidden = total <= entries.length;
    if (input !== null && input.value !== data.contains) input.value = data.contains;
  }
  render(first, options.data);

  // With no Contains box and no option, Clear takes the focus, so Escape still reaches the dialog.
  if (options.focusIn) fallback().focus();

  return {
    columnId: first.id,
    update: render,
    setOpener: mounted.setOpener,
    hasFocus: () => node.contains(document.activeElement),
    dispose: mounted.dispose,
  };
}

/** One column in the Columns popover. */
export interface ColumnChoice {
  id: string;
  /** What the column is called in the view: its custom name, else its label. */
  label: string;
  /** The column's own label, which an empty name restores. */
  original: string;
  /** Whether the column has a custom name. */
  renamed: boolean;
  shown: boolean;
  filtered: boolean;
  /** The only shown column, which cannot be hidden. */
  only: boolean;
}

interface ColumnsPopoverOptions {
  root: HTMLElement;
  opener: HTMLElement;
  choices: readonly ColumnChoice[];
  /** Move the focus into the popover; set only when it was already inside the table. */
  focusIn: boolean;
  onShow: (id: string, shown: boolean) => void;
  onMove: (id: string, direction: -1 | 1) => void;
  /** The name typed for a column; an empty one restores its label. */
  onRename: (id: string, name: string) => void;
  onDismiss: (restoreFocus: boolean) => void;
}

export interface ColumnsPopover {
  /** Shows the columns again in place; the focused control stays, and a rename under way keeps its field. */
  update: (choices: readonly ColumnChoice[]) => void;
  setOpener: (opener: HTMLElement) => void;
  hasFocus: () => boolean;
  /** Closes the popover. A rename under way keeps the name typed so far, as a blur would. */
  dispose: () => void;
}

/** A rename under way: its row and its text field last through refreshes until it ends. */
interface Rename {
  id: string;
  row: HTMLElement;
  field: HTMLInputElement;
}

/**
 * The Columns popover: every column in order, with a checkbox that shows it, a button that renames it
 * (and, once renamed, one that restores its label) and buttons that move it.
 */
export function openColumnsPopover(options: ColumnsPopoverOptions): ColumnsPopover {
  const { root, onShow, onMove, onRename } = options;
  const node = el('div', 'records-popover-columns');
  node.setAttribute('role', 'dialog');
  node.setAttribute('aria-label', 'Columns');
  // Focusable but no Tab stop, so the focus can stay in the dialog when no control is enabled.
  node.tabIndex = -1;
  const list = el('ul', 'records-columns');
  node.append(list);

  let current: readonly ColumnChoice[] = options.choices;
  /** The move button to focus after the next render, if it is still enabled. */
  let moved: { id: string; direction: -1 | 1 } | null = null;
  let rename: Rename | null = null;
  /** The column whose Rename button takes the focus at the next render: a rename ended from inside. */
  let renamed: string | null = null;
  /** Set while the list is drawn, when a blur of the field is not the user's doing. */
  let rendering = false;
  let blurTimer: ReturnType<typeof setTimeout> | undefined;

  const mounted = mountPopover({ root, node, opener: options.opener, onDismiss: options.onDismiss });

  function focusIdOf(target: Element | null): string | null {
    return target !== null && node.contains(target) ? target.getAttribute('data-focus-id') : null;
  }

  /** Focuses the enabled control with this focus ID without scrolling; it is null when there is none. */
  function focusById(id: string): HTMLElement | null {
    for (const control of list.querySelectorAll<HTMLElement>('[data-focus-id]')) {
      if (control.getAttribute('data-focus-id') !== id) continue;
      if (control instanceof HTMLButtonElement && control.disabled) return null;
      control.focus(NO_SCROLL);
      return control;
    }
    return null;
  }

  /**
   * Scrolls the list, and nothing around it, just enough to show `control`: a moved column's button
   * stays in sight, while the table and the page keep their scroll.
   */
  function reveal(control: HTMLElement): void {
    const box = list.getBoundingClientRect();
    const top = box.top + list.clientTop;
    const bottom = top + list.clientHeight;
    const at = control.getBoundingClientRect();
    if (at.top < top) list.scrollTop -= top - at.top;
    else if (at.bottom > bottom) list.scrollTop += at.bottom - bottom;
  }

  function moveButton(choice: ColumnChoice, direction: -1 | 1, enabled: boolean): HTMLButtonElement {
    const word = direction < 0 ? 'up' : 'down';
    const button = el('button', 'records-column-move', direction < 0 ? '↑' : '↓');
    button.type = 'button';
    button.disabled = !enabled;
    button.dataset.focusId = `${direction < 0 ? 'up' : 'down'}:${choice.id}`;
    button.setAttribute('aria-label', `Move ${choice.label} ${word}`);
    button.addEventListener('click', () => {
      moved = { id: choice.id, direction };
      onMove(choice.id, direction);
    });
    return button;
  }

  function iconButton(className: string, glyph: string, focusId: string, name: string): HTMLButtonElement {
    const button = el('button', className, glyph);
    button.type = 'button';
    button.dataset.focusId = focusId;
    button.setAttribute('aria-label', name);
    button.title = name;
    return button;
  }

  function renameButton(choice: ColumnChoice): HTMLButtonElement {
    const button = iconButton('records-column-rename', '✎', `rename:${choice.id}`, `Rename ${choice.label}`);
    button.addEventListener('click', () => startRename(choice.id));
    return button;
  }

  function resetButton(choice: ColumnChoice): HTMLButtonElement {
    const name = `Reset ${choice.label} to ${choice.original}`;
    const button = iconButton('records-column-reset', '↺', `reset:${choice.id}`, name);
    button.addEventListener('click', () => {
      renamed = choice.id;
      onRename(choice.id, '');
      renamed = null;
    });
    return button;
  }

  const controls = (): HTMLElement[] => [...list.querySelectorAll<HTMLElement>('[data-focus-id]')];
  const enabled = (control: HTMLElement): boolean =>
    !((control instanceof HTMLButtonElement || control instanceof HTMLInputElement) && control.disabled);

  /** Focuses the enabled control nearest to `index` in the list's control order, else the dialog itself. */
  function fallback(index: number): void {
    const all = controls();
    let best: HTMLElement | null = null;
    let distance = Infinity;
    all.forEach((control, i) => {
      if (!enabled(control) || Math.abs(i - index) >= distance) return;
      best = control;
      distance = Math.abs(i - index);
    });
    (best ?? node).focus(NO_SCROLL);
  }

  /** Opens a text field in place of the column's name. It only ever starts from the user's own press here. */
  function startRename(id: string): void {
    if (rename?.id === id) return;
    endRename(true, false, false);
    const choice = current.find((other) => other.id === id);
    if (choice === undefined) return;
    const field = el('input', 'records-column-field');
    field.type = 'text';
    field.maxLength = COLUMN_NAME_MAX;
    field.value = choice.label;
    field.placeholder = choice.original;
    field.spellcheck = false;
    field.autocomplete = 'off';
    field.dataset.focusId = `name:${id}`;
    field.setAttribute('aria-label', `Rename ${choice.label}`);
    field.title = `Enter keeps the name and Escape cancels. An empty name restores ${choice.original}.`;
    field.addEventListener('keydown', (event) => {
      if (event.isComposing || (event.key !== 'Enter' && event.key !== 'Escape')) return;
      // Escape cancels the rename only; the popover stays open.
      event.preventDefault();
      event.stopPropagation();
      endRename(event.key === 'Enter', true, true);
    });
    field.addEventListener('blur', () => {
      if (rendering || rename?.field !== field) return;
      clearTimeout(blurTimer);
      // The rename ends once the focus has moved, so the redraw it brings never removes the control
      // taking the focus. While the field still has the focus, only the window lost it: keep editing.
      blurTimer = setTimeout(() => {
        if (rename?.field === field && document.activeElement !== field) endRename(true, false, true);
      }, 0);
    });
    const row = el('li', 'records-column records-column-renaming');
    row.append(field);
    rename = { id, row, field };
    render(current);
    field.focus(NO_SCROLL);
    field.select();
  }

  /**
   * Ends the rename under way. `keep` keeps the typed name (Enter, a blur, the popover closing),
   * `refocus` gives its Rename button the focus, and `redraw` draws the row without its field when
   * the name changed nothing and so brought no update.
   */
  function endRename(keep: boolean, refocus: boolean, redraw: boolean): void {
    const ending = rename;
    if (ending === null) return;
    clearTimeout(blurTimer);
    rename = null;
    if (refocus) renamed = ending.id;
    if (keep) onRename(ending.id, ending.field.value);
    if (redraw && ending.field.isConnected) render(current);
    renamed = null;
  }

  const choiceName = (choice: ColumnChoice): string => `${choice.label}${choice.filtered ? ' · filtered' : ''}`;

  /** The row of one column. The row being renamed is the same node, its field untouched, with fresh controls around it. */
  function row(choice: ColumnChoice, i: number, count: number): HTMLElement {
    const check = el('input', 'records-column-show');
    check.type = 'checkbox';
    check.checked = choice.shown;
    check.dataset.focusId = `show:${choice.id}`;
    if (choice.only) {
      check.disabled = true;
      check.title = 'At least one column stays visible.';
    }
    check.addEventListener('change', () => onShow(choice.id, check.checked));
    const choiceLabel = el('label', 'records-column-choice');
    const up = moveButton(choice, -1, i > 0);
    const down = moveButton(choice, 1, i < count - 1);
    if (rename?.id === choice.id) {
      const { row: kept, field } = rename;
      // The field holds the name, so the checkbox carries its own.
      check.setAttribute('aria-label', choiceName(choice));
      choiceLabel.append(check);
      if (field.placeholder !== choice.original) field.placeholder = choice.original;
      for (const child of [...kept.children]) if (child !== field) child.remove();
      field.before(choiceLabel);
      field.after(up, down);
      return kept;
    }
    choiceLabel.append(check, el('span', 'records-column-name', choiceName(choice)));
    const li = el('li', 'records-column');
    li.append(choiceLabel, renameButton(choice));
    if (choice.renamed) li.append(resetButton(choice));
    li.append(up, down);
    return li;
  }

  /**
   * Puts the rows in the list. The row being renamed stays where it is and the others go around it,
   * since a field that moves loses the focus and its caret; otherwise the list is drawn afresh.
   */
  function place(rows: readonly HTMLElement[]): void {
    const kept = rename?.row;
    const at = kept === undefined ? -1 : rows.indexOf(kept);
    if (kept === undefined || at < 0 || kept.parentElement !== list) {
      list.replaceChildren(...rows);
      return;
    }
    for (const child of [...list.children]) if (child !== kept) child.remove();
    kept.before(...rows.slice(0, at));
    kept.after(...rows.slice(at + 1));
  }

  function render(choices: readonly ColumnChoice[]): void {
    current = choices;
    // A column that went takes its rename with it.
    if (rename !== null && !choices.some((choice) => choice.id === rename?.id)) {
      clearTimeout(blurTimer);
      rename = null;
    }
    const inside = node.contains(document.activeElement);
    const heldIndex = controls().findIndex((control) => control === document.activeElement);
    const held = focusIdOf(document.activeElement);
    const wanted = moved;
    moved = null;
    const back = renamed;
    renamed = null;
    rendering = true;
    try {
      mounted.quietly(() => {
        place(choices.map((choice, i) => row(choice, i, choices.length)));
        if (back !== null && inside) {
          // A rename ended from inside: the focus goes back to the column's Rename button.
          focusById(`rename:${back}`);
        } else if (wanted !== null && held !== null) {
          // An explicit move: the focus follows the moved column, and the list scrolls to keep it in
          // sight. A passive refresh below only puts the focus back, and the list keeps its scroll.
          const same = `${wanted.direction < 0 ? 'up' : 'down'}:${wanted.id}`;
          const other = `${wanted.direction < 0 ? 'down' : 'up'}:${wanted.id}`;
          const control = focusById(same) ?? focusById(other);
          if (control !== null) reveal(control);
        } else if (held !== null && document.activeElement?.getAttribute('data-focus-id') !== held) {
          // The rename field is still focused, with its caret, and is left alone.
          focusById(held);
        }
        // The focused control went, or is now disabled: keep the focus in the dialog, so Escape works.
        if (inside && !node.contains(document.activeElement)) fallback(Math.max(0, heldIndex));
      });
    } finally {
      rendering = false;
    }
  }
  render(options.choices);

  if (options.focusIn) {
    list.querySelector<HTMLElement>('input:not(:disabled)')?.focus();
  }

  return {
    update: render,
    setOpener: mounted.setOpener,
    hasFocus: () => node.contains(document.activeElement),
    dispose() {
      endRename(true, false, false);
      clearTimeout(blurTimer);
      mounted.dispose();
    },
  };
}
