import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent, ReactNode } from 'react';
import { useBackdropPress } from './useBackdropPress';
import { useHideRest } from './useHideRest';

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
  /**
   * For a question over the whole page: where the focus was, since the page under it is inert by now.
   * No key goes on to the page, and with the focus nowhere `Escape` and `Tab` are still the question's.
   */
  over?: { from: Element | null };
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
  over,
  onConfirm,
  onCancel,
}: ConfirmDialogProps) {
  // One may be over another.
  const id = useId();
  const backdrop = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const details = useRef<HTMLDivElement>(null);
  const heldKey = useRef(keyHeld);
  const [holding, setHolding] = useState(keyHeld);

  const backdropPress = useBackdropPress(onCancel);
  useHideRest(backdrop);
  const opened = useRef(over);
  useEffect(() => {
    const previous = opened.current === undefined ? document.activeElement : opened.current.from;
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

  function onKeyDown(event: Pick<globalThis.KeyboardEvent, 'key' | 'shiftKey' | 'preventDefault'>) {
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

  const latestKeyDown = useRef(onKeyDown);
  useLayoutEffect(() => { latestKeyDown.current = onKeyDown; });
  const alone = over !== undefined;
  useEffect(() => {
    if (!alone) return;
    // On the body: after the question's own handlers, and before the page's on the document and window.
    const { body } = document;
    function own(event: globalThis.KeyboardEvent) {
      if (!(event.target instanceof Node && backdrop.current?.contains(event.target))) latestKeyDown.current(event);
      event.stopPropagation();
    }
    body.addEventListener('keydown', own);
    return () => body.removeEventListener('keydown', own);
  }, [alone]);

  return (
    <div
      ref={backdrop}
      className="confirm-backdrop"
      onKeyDown={onKeyDown}
      {...backdropPress}
    >
      {/* In WebKit a press on a button focuses what is around it: this, so the keys stay the question's. */}
      <div
        className="confirm-close"
        role="alertdialog"
        tabIndex={-1}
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
