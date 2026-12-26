import { displayCell } from '../../model/records';
import type { Column } from '../../model/records';
import { COLUMN_NAME_MAX, EMPTY_VALUE, VALUE_LIST_MAX, offersContains } from '../../model/tableView';
import type { ValueList } from '../../model/tableView';
import { el, stateNode } from './dom';

/** A focus a refresh restores: it never scrolls, so the table and the list keep their scroll. */
const NO_SCROLL: FocusOptions = { preventScroll: true };

/** A key pressed while an input method composes text belongs to it, Escape and Enter included. */
function composing(event: KeyboardEvent): boolean {
  return event.isComposing || event.keyCode === 229;
}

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
 * Escape is swallowed when the focus is inside, in the rest of the table, or on what the table is in with this on top.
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
    if (event.key !== 'Escape' || composing(event)) return;
    event.preventDefault();
    event.stopPropagation();
    onDismiss(true);
  };
  const onLooseKey = (event: KeyboardEvent): void => {
    const target = event.target as Node;
    if (event.key !== 'Escape' || composing(event) || node.contains(target)) return;
    // A click on the opener can leave the focus on the page, or on what the table is in.
    const around = target.contains(node) && [...document.querySelectorAll('[role="dialog"], [role="alertdialog"]')].at(-1) === node;
    if (!around && !root.contains(target)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    onDismiss(false);
  };
  const onFocusOut = (event: FocusEvent): void => {
    if (!quiet && outside(event.relatedTarget)) onDismiss(false);
  };
  document.addEventListener('pointerdown', onPointerDown, true);
  document.addEventListener('keydown', onLooseKey, true);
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
      document.removeEventListener('keydown', onLooseKey, true);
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
  /** Hooked tables accept gestures only from the chooser's current controls. */
  guardControls?: boolean;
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

/** A rename under way: its text field lasts through refreshes until it ends. */
interface Rename {
  id: string;
  field: HTMLInputElement;
  /** What the field held when it opened: ending with it unchanged changes nothing. */
  start: string;
}

/** One column's row. Its nodes last as long as the column, so a refresh updates them in place. */
interface ChoiceRow {
  li: HTMLLIElement;
  label: HTMLLabelElement;
  check: HTMLInputElement;
  name: HTMLSpanElement;
  rename: HTMLButtonElement;
  reset: HTMLButtonElement;
  up: HTMLButtonElement;
  down: HTMLButtonElement;
}

const ONLY_SHOWN = 'At least one column stays visible.';

function setAttr(node: Element, name: string, value: string): void {
  if (node.getAttribute(name) !== value) node.setAttribute(name, value);
}

/** Adds or removes `node`, never moving it or anything around it while it stays. */
function present(node: Element, wanted: boolean, insert: () => void): void {
  if (wanted && node.parentElement === null) insert();
  else if (!wanted && node.parentElement !== null) node.remove();
}

/**
 * The Columns popover: every column in order, with a checkbox that shows it, a button that renames it
 * (and, once renamed, one that restores its label) and buttons that move it. A refresh updates each
 * row's nodes in place, so a control the user is pressing, or that has the focus, is never replaced.
 */
export function openColumnsPopover(options: ColumnsPopoverOptions): ColumnsPopover {
  const { root, guardControls, onShow, onMove, onRename } = options;
  const node = el('div', 'records-popover-columns');
  node.setAttribute('role', 'dialog');
  node.setAttribute('aria-label', 'Columns');
  // Focusable but no Tab stop, so the focus can stay in the dialog when no control is enabled.
  node.tabIndex = -1;
  const list = el('ul', 'records-columns');
  node.append(list);

  let current: readonly ColumnChoice[] = options.choices;
  const rows = new Map<string, ChoiceRow>();
  /** The move just pressed, whose button keeps the focus and stays in sight. */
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

  function button(className: string, glyph: string, focusId: string): HTMLButtonElement {
    const made = el('button', className, glyph);
    made.type = 'button';
    made.dataset.focusId = focusId;
    return made;
  }

  function canUse(control: HTMLButtonElement | HTMLInputElement): boolean {
    return !guardControls || (!control.disabled && root.contains(node) && node.contains(control));
  }

  function createRow(id: string): ChoiceRow {
    const li = el('li', 'records-column');
    // A later row under the same id does not revive this row or its handlers.
    const current = (control: HTMLButtonElement | HTMLInputElement): boolean =>
      !guardControls || (rows.get(id)?.li === li && li.contains(control) && canUse(control));
    const check = el('input', 'records-column-show');
    check.type = 'checkbox';
    check.dataset.focusId = `show:${id}`;
    check.addEventListener('change', () => {
      if (current(check)) onShow(id, check.checked);
    });
    const name = el('span', 'records-column-name');
    const label = el('label', 'records-column-choice');
    label.append(check, name);
    const renameButton = button('records-column-rename', '✎', `rename:${id}`);
    const canRename = () => current(renameButton);
    renameButton.addEventListener('click', () => startRename(id, canRename));
    const reset = button('records-column-reset', '↺', `reset:${id}`);
    reset.addEventListener('click', () => {
      if (!current(reset)) return;
      renamed = id;
      onRename(id, '');
      renamed = null;
    });
    const move = (direction: -1 | 1): HTMLButtonElement => {
      const made = button('records-column-move', direction < 0 ? '↑' : '↓', `${direction < 0 ? 'up' : 'down'}:${id}`);
      made.addEventListener('click', () => {
        if (!current(made)) return;
        moved = { id, direction };
        onMove(id, direction);
        moved = null;
      });
      return made;
    };
    const up = move(-1);
    const down = move(1);
    li.append(label, renameButton, reset, up, down);
    return { li, label, check, name, rename: renameButton, reset, up, down };
  }

  const choiceName = (choice: ColumnChoice): string => `${choice.label}${choice.filtered ? ' · filtered' : ''}`;

  /** Brings a row up to date without replacing any node that stays: a rename swaps its name and buttons for the field. */
  function updateRow(row: ChoiceRow, choice: ColumnChoice, i: number, count: number): void {
    const named = choiceName(choice);
    if (row.name.textContent !== named) row.name.textContent = named;
    // The checkbox carries its own name, which the field takes the place of during a rename.
    setAttr(row.check, 'aria-label', named);
    if (row.check.checked !== choice.shown) row.check.checked = choice.shown;
    row.check.disabled = choice.only;
    if (row.check.title !== (choice.only ? ONLY_SHOWN : '')) row.check.title = choice.only ? ONLY_SHOWN : '';
    for (const [control, name] of [
      [row.rename, `Rename ${choice.label}`],
      [row.reset, `Reset ${choice.label} to ${choice.original}`],
    ] as const) {
      setAttr(control, 'aria-label', name);
      if (control.title !== name) control.title = name;
    }
    setAttr(row.up, 'aria-label', `Move ${choice.label} up`);
    setAttr(row.down, 'aria-label', `Move ${choice.label} down`);
    row.up.disabled = i === 0;
    row.down.disabled = i === count - 1;
    const editing = rename?.id === choice.id ? rename : null;
    for (const field of row.li.querySelectorAll('.records-column-field')) {
      if (field !== editing?.field) field.remove();
    }
    if (editing !== null) {
      if (editing.field.parentElement !== row.li) row.label.after(editing.field);
      if (editing.field.placeholder !== choice.original) editing.field.placeholder = choice.original;
    }
    row.li.classList.toggle('records-column-renaming', editing !== null);
    present(row.name, editing === null, () => row.check.after(row.name));
    present(row.reset, editing === null && choice.renamed, () => row.up.before(row.reset));
    present(row.rename, editing === null, () =>
      (row.reset.parentElement === row.li ? row.reset : row.up).before(row.rename),
    );
  }

  /**
   * Puts the rows in the list in order with the fewest moves. The row holding the focus stays where it
   * is and the others go around it, since a node that moves loses the focus; a row that went is removed.
   */
  function place(nodes: readonly HTMLElement[]): void {
    const keep = new Set<Element>(nodes);
    for (const child of [...list.children]) if (!keep.has(child)) child.remove();
    const active = document.activeElement;
    const focused = nodes.findIndex((li) => li.parentElement === list && active !== null && li.contains(active));
    const stays = focused >= 0 ? focused : nodes.findIndex((li) => li.parentElement === list);
    if (stays < 0) {
      list.append(...nodes);
      return;
    }
    for (let k = stays + 1; k < nodes.length; k += 1) {
      const before = nodes[k - 1] as HTMLElement;
      if (before.nextElementSibling !== nodes[k]) before.after(nodes[k] as HTMLElement);
    }
    for (let k = stays - 1; k >= 0; k -= 1) {
      const after = nodes[k + 1] as HTMLElement;
      if (after.previousElementSibling !== nodes[k]) after.before(nodes[k] as HTMLElement);
    }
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
  function startRename(id: string, canRename: () => boolean): void {
    if (!canRename() || rename?.id === id) return;
    endRename(true, false, false);
    if (guardControls && (!canRename() || rename !== null)) return;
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
    const isCurrentEditor = () => rename?.field === field && canUse(field);
    field.addEventListener('keydown', (event) => {
      if (guardControls && !isCurrentEditor()) {
        event.stopPropagation();
        return;
      }
      // A key while composing is the input method's, Escape and Enter included: it neither ends the
      // rename nor reaches the dialog, which would close and keep the draft.
      if (composing(event)) {
        event.stopPropagation();
        return;
      }
      if (event.key !== 'Enter' && event.key !== 'Escape') return;
      // Escape cancels the rename only; the popover stays open.
      event.preventDefault();
      event.stopPropagation();
      endRename(event.key === 'Enter', true, true);
    });
    field.addEventListener('blur', () => {
      if (rendering || !isCurrentEditor()) return;
      clearTimeout(blurTimer);
      // The rename ends once the focus has moved. Its redraw only updates the rows in place, so the
      // control taking the focus, or being pressed, stays. While the field still has the focus, only
      // the window lost it: keep editing.
      blurTimer = setTimeout(() => {
        if (isCurrentEditor() && document.activeElement !== field) endRename(true, false, true);
      }, 0);
    });
    rename = { id, field, start: field.value };
    render(current);
    if (guardControls && !isCurrentEditor()) return;
    field.focus(NO_SCROLL);
    if (!guardControls || isCurrentEditor()) field.select();
  }

  /**
   * Ends the rename under way. `keep` keeps the typed name (Enter, a blur, the popover closing) if it
   * was edited at all: a field left as it opened changes nothing. `refocus` gives the column's Rename
   * button the focus, and `redraw` takes the field away when no update did.
   */
  function endRename(keep: boolean, refocus: boolean, redraw: boolean): void {
    const ending = rename;
    if (ending === null) return;
    clearTimeout(blurTimer);
    rename = null;
    if (refocus) renamed = ending.id;
    if (keep && ending.field.value !== ending.start) onRename(ending.id, ending.field.value);
    if (redraw && ending.field.isConnected) render(current);
    renamed = null;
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
    const back = renamed;
    renamed = null;
    rendering = true;
    try {
      mounted.quietly(() => {
        const ids = new Set(choices.map((choice) => choice.id));
        for (const id of [...rows.keys()]) if (!ids.has(id)) rows.delete(id);
        const nodes = choices.map((choice, i) => {
          let row = rows.get(choice.id);
          if (row === undefined) {
            row = createRow(choice.id);
            rows.set(choice.id, row);
          }
          updateRow(row, choice, i, choices.length);
          return row.li;
        });
        place(nodes);
        if (back !== null && inside) {
          // A rename ended from inside: the focus goes back to the column's Rename button.
          focusById(`rename:${back}`);
        } else if (wanted !== null && held !== null) {
          // An explicit move: the focus stays with the moved column, on the other move button once
          // this one is disabled, and the list scrolls to keep it in sight. A passive refresh leaves
          // the focus and the list's scroll alone.
          const same = `${wanted.direction < 0 ? 'up' : 'down'}:${wanted.id}`;
          const other = `${wanted.direction < 0 ? 'down' : 'up'}:${wanted.id}`;
          const control = focusById(same) ?? focusById(other);
          if (control !== null) reveal(control);
        }
        // The focused control went, or is now disabled: keep the focus in the dialog, so Escape works.
        const active = document.activeElement;
        const lost = !node.contains(active) || (active instanceof HTMLElement && !enabled(active));
        if (inside && lost) fallback(Math.max(0, heldIndex));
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
