import { useEffect, useId, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent, ReactNode } from 'react';

interface ConfirmDialogProps {
  title: string;
  text: string;
  children?: ReactNode;
  confirmLabel: string;
  cancelLabel?: string;
  /** The confirm button reads as destructive. */
  danger?: boolean;
  /**
   * Whether Enter was down when the question opened: the palette runs its entry on Enter, and Enter
   * on a focused button clicks it, so the key may still be held. Then a keyboard-made click waits for
   * the hold to end. A question opened by the pointer starts with no hold.
   */
  keyHeld?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

/** The keys that activate a focused button. */
function isActivationKey(key: string): boolean {
  return key === 'Enter' || key === ' ';
}

/** A question with Cancel and a confirm button. Cancel has the focus, and a held key can't answer. */
export function ConfirmDialog({
  title,
  text,
  children,
  confirmLabel,
  cancelLabel = 'Cancel',
  danger = false,
  keyHeld = false,
  onConfirm,
  onCancel,
}: ConfirmDialogProps) {
  // One may be over another.
  const id = useId();
  const cancel = useRef<HTMLButtonElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const details = useRef<HTMLDivElement>(null);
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
    const stops = [details.current, cancel.current, confirm.current].filter((element) => element !== null);
    const index = stops.findIndex((element) => element === document.activeElement);
    const next = (index + (event.shiftKey ? -1 : 1) + stops.length) % stops.length;
    stops[next]?.focus();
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
        aria-labelledby={`${id}-title`}
        aria-describedby={`${id}-text`}
      >
        <h2 id={`${id}-title`}>{title}</h2>
        <p id={`${id}-text`}>{text}</p>
        {children != null && (
          <div ref={details} className="confirm-details" role="region" aria-label="Confirmation details" tabIndex={0}>
            {children}
          </div>
        )}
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
            {cancelLabel}
          </button>
          <button
            ref={confirm}
            type="button"
            className={danger ? 'button-danger' : undefined}
            onKeyDown={onButtonKeyDown}
            onClick={(event) => {
              if (heldKeyClick(event)) return;
              onConfirm();
            }}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
