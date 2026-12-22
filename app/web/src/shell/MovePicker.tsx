import { useEffect, useId, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent } from 'react';
import { type DragSource, type DropTarget, type MoveGroup, moveGroupHeading } from '../model/tileDrop';
import { giveFocusTo } from './dialogFocus';
import './panelPicker.css';

interface MovePickerProps {
  source: DragSource;
  /** Every tile with the places the source can go in it, as `moveTargets` lists them. */
  groups: readonly MoveGroup[];
  /** The name on a panel's tab. */
  nameOf: (panel: string) => string;
  /** The element that had the focus before the dialog was asked for; the focus returns to it on cancel. Defaults to the focused element at mount. */
  opener?: Element | null;
  /** Whether Enter was down when the picker opened: a keyboard-made click waits for the hold to end. */
  keyHeld?: boolean;
  /** Moves the source to the target; false when nothing was sent, and the picker then stays open. */
  onPick: (target: DropTarget, opener: Element | null) => boolean;
  onClose: () => void;
}

const FIRST_OPTION = '[data-picker-option]:not([aria-disabled="true"])';

function isActivationKey(key: string): boolean {
  return key === 'Enter' || key === ' ';
}

/**
 * The "Move … to" dialog: the keyboard's way to drop a tab or a tile. It takes the focus only when a
 * gesture opens it, and a cancel gives the focus back.
 */
export function MovePicker({
  source,
  groups,
  nameOf,
  opener: openerProp,
  keyHeld = false,
  onPick,
  onClose,
}: MovePickerProps) {
  const titleId = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const opener = useRef<Element | null>(openerProp ?? null);
  // Set once the dialog has settled the focus itself, by a pick or a cancel.
  const answered = useRef(false);
  const heldKey = useRef(keyHeld);
  const [holding, setHolding] = useState(keyHeld);

  function focusFirst() {
    (dialog.current?.querySelector<HTMLElement>(FIRST_OPTION) ?? cancel.current)?.focus();
  }

  useEffect(() => {
    opener.current ??= document.activeElement;
    focusFirst();
    return () => {
      // Dropped by the shell: a cancel too.
      if (!answered.current) giveFocusTo(dialog.current, opener.current);
    };
  }, []);

  // A newer layout can take away the focused option; the focus stays in the dialog.
  useEffect(() => {
    if (document.activeElement === null || document.activeElement === document.body) focusFirst();
  }, [groups]);

  // The release of Enter, or a fresh press of an activation key (not an auto-repeat), ends the hold.
  // Capture runs before a focused button turns the keydown into a click.
  useEffect(() => {
    if (!holding) return;
    function release() {
      heldKey.current = false;
      setHolding(false);
    }
    function onKeyDown(event: globalThis.KeyboardEvent) {
      if (!event.repeat && isActivationKey(event.key)) release();
    }
    function onKeyUp(event: globalThis.KeyboardEvent) {
      if (event.key === 'Enter') release();
    }
    window.addEventListener('blur', release);
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('keyup', onKeyUp, true);
    return () => {
      window.removeEventListener('blur', release);
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('keyup', onKeyUp, true);
    };
  }, [holding]);

  /** Gives the focus back while the dialog is still up, so the shell doesn't take it for the user's move. */
  function cancelPicker() {
    answered.current = true;
    giveFocusTo(dialog.current, opener.current);
    onClose();
  }

  /** A click the keyboard made (`detail` 0) while the opening key is still held is not an answer. */
  function heldKeyClick(event: MouseEvent<HTMLButtonElement>): boolean {
    return heldKey.current && event.detail === 0;
  }

  /** An auto-repeated activation key never answers: an answer takes its own press. */
  function onButtonKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.repeat && isActivationKey(event.key)) event.preventDefault();
  }

  function onKeyDown(event: KeyboardEvent) {
    const root = dialog.current;
    if (event.key === 'Escape') {
      event.preventDefault();
      cancelPicker();
      return;
    }
    if (root === null) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      const options = [...root.querySelectorAll<HTMLElement>('[data-picker-option]')];
      const at = options.indexOf(document.activeElement as HTMLElement);
      // The dialog itself has the focus after a press on its own text: start from the end.
      if (options.length === 0 || (at < 0 && document.activeElement !== root)) return;
      event.preventDefault();
      const down = event.key === 'ArrowDown';
      const from = at < 0 && !down ? 0 : at;
      const next = (from + (down ? 1 : options.length - 1)) % options.length;
      options[next]?.focus();
      return;
    }
    if (event.key !== 'Tab') return;
    const stops = [...root.querySelectorAll<HTMLElement>('button')];
    event.preventDefault();
    const at = stops.indexOf(document.activeElement as HTMLElement);
    const delta = event.shiftKey ? -1 : 1;
    const next = at < 0 ? (event.shiftKey ? stops.length - 1 : 0) : (at + delta + stops.length) % stops.length;
    stops[next]?.focus();
  }

  return (
    <div
      className="confirm-backdrop"
      onKeyDown={onKeyDown}
      onClick={(event) => {
        if (event.target === event.currentTarget) cancelPicker();
      }}
    >
      <div ref={dialog} className="panel-picker" role="dialog" aria-modal="true" aria-labelledby={titleId} tabIndex={-1}>
        <h2 id={titleId}>{source.kind === 'tab' ? `Move ${nameOf(source.panel)} to` : 'Move this tile to'}</h2>
        {groups.map((group) => {
          const headingId = `${titleId}-${String(group.number)}`;
          return (
            <div
              key={group.tile}
              className="panel-picker-group"
              role="group"
              aria-labelledby={headingId}
              data-move-tile={group.tile}
            >
              <h3 id={headingId}>{moveGroupHeading(group, group.shown === null ? null : nameOf(group.shown))}</h3>
              {group.options.map((option, i) => {
                const reasonId = `${headingId}-${String(i)}-reason`;
                return (
                  <div key={option.label} className="panel-picker-group">
                    <button
                      type="button"
                      className="panel-picker-option"
                      data-picker-option={`${group.tile}:${option.label}`}
                      aria-disabled={option.disabled !== null}
                      aria-describedby={option.disabled === null ? undefined : reasonId}
                      onKeyDown={onButtonKeyDown}
                      onClick={(event) => {
                        if (option.disabled !== null || heldKeyClick(event)) return;
                        if (!onPick(option.target, opener.current)) return;
                        answered.current = true;
                        onClose();
                      }}
                    >
                      <span className="panel-picker-title">{option.label}</span>
                    </button>
                    {option.disabled !== null && (
                      <p id={reasonId} className="panel-picker-reason">
                        {option.disabled}
                      </p>
                    )}
                  </div>
                );
              })}
            </div>
          );
        })}
        <div className="confirm-actions">
          <button
            ref={cancel}
            type="button"
            onKeyDown={onButtonKeyDown}
            onClick={(event) => {
              if (heldKeyClick(event)) return;
              cancelPicker();
            }}
          >
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}
