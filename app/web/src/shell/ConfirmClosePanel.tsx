import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent } from 'react';
import type { PanelLifetime } from '../model/panels';

interface ConfirmClosePanelProps {
  label: string;
  /** A scratch close deletes the panel; a persistent close keeps its files. */
  lifetime: PanelLifetime;
  /**
   * Whether Enter was down when the question opened: the palette runs its entry on Enter, and Enter
   * on a focused × clicks it, so the key may still be held. Then a keyboard-made click waits for the
   * hold to end. A question opened by the pointer starts with no hold.
   */
  keyHeld?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

const WORDING = {
  scratch: {
    title: 'Close scratch panel?',
    text: (label: string) =>
      `Closing ${label} deletes its content, and it can't be restored. Pin it first to keep it in the project.`,
    confirm: 'Close and delete',
    confirmClass: 'button-danger',
  },
  persistent: {
    title: 'Close panel?',
    text: (label: string) =>
      `Closing ${label} takes it off the screen. Its files stay in the project, and you can reopen it from ⌘K.`,
    confirm: 'Close',
    confirmClass: undefined,
  },
} as const;

/** The keys that activate a focused button. */
function isActivationKey(key: string): boolean {
  return key === 'Enter' || key === ' ';
}

/** Asks before a panel is closed: a scratch close deletes its content, a persistent one hides it. */
export function ConfirmClosePanel({
  label,
  lifetime,
  keyHeld = false,
  onConfirm,
  onCancel,
}: ConfirmClosePanelProps) {
  const wording = WORDING[lifetime];
  const cancel = useRef<HTMLButtonElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const heldKey = useRef(keyHeld);
  const [holding, setHolding] = useState(keyHeld);

  useEffect(() => {
    const previous = document.activeElement;
    cancel.current?.focus();
    return () => {
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);

  // The release of Enter, or a fresh press of an activation key (not an auto-repeat), ends the hold;
  // other keys, such as a modifier let go, don't. Capture runs before a focused button turns the
  // keydown into a click.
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
    // A window that loses focus never hears the release, so the key no longer counts as held.
    window.addEventListener('blur', release);
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('keyup', onKeyUp, true);
    return () => {
      window.removeEventListener('blur', release);
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('keyup', onKeyUp, true);
    };
  }, [holding]);

  /** A click the keyboard made (`detail` 0) while the opening key is still held is not an answer. */
  function heldKeyClick(event: MouseEvent<HTMLButtonElement>): boolean {
    return heldKey.current && event.detail === 0;
  }

  /** An auto-repeated activation key never answers: an answer takes its own press. */
  function onButtonKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.repeat && isActivationKey(event.key)) event.preventDefault();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      event.preventDefault();
      onCancel();
      return;
    }
    if (event.key !== 'Tab') return;
    event.preventDefault();
    const other = document.activeElement === cancel.current ? confirm.current : cancel.current;
    other?.focus();
  }

  return (
    <div
      className="confirm-backdrop"
      onKeyDown={onKeyDown}
      onClick={(event) => {
        if (event.target === event.currentTarget) onCancel();
      }}
    >
      <div
        className="confirm-close"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="confirm-close-title"
        aria-describedby="confirm-close-text"
      >
        <h2 id="confirm-close-title">{wording.title}</h2>
        <p id="confirm-close-text">{wording.text(label)}</p>
        <div className="confirm-actions">
          <button
            ref={cancel}
            type="button"
            onKeyDown={onButtonKeyDown}
            onClick={(event) => {
              if (heldKeyClick(event)) return;
              onCancel();
            }}
          >
            Cancel
          </button>
          <button
            ref={confirm}
            type="button"
            className={wording.confirmClass}
            onKeyDown={onButtonKeyDown}
            onClick={(event) => {
              if (heldKeyClick(event)) return;
              onConfirm();
            }}
          >
            {wording.confirm}
          </button>
        </div>
      </div>
    </div>
  );
}
