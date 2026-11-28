import { useEffect, useRef } from 'react';
import type { KeyboardEvent } from 'react';

interface ConfirmClosePanelProps {
  label: string;
  /** A scratch close deletes the panel; a persistent close keeps its files. */
  lifetime: 'scratch' | 'persistent';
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
      `Closing ${label} takes it off the screen. Its files stay in the project, and it's listed again after the daemon restarts.`,
    confirm: 'Close',
    confirmClass: undefined,
  },
} as const;

/** Asks before a panel is closed: a scratch close deletes its content, a persistent one hides it. */
export function ConfirmClosePanel({ label, lifetime, onConfirm, onCancel }: ConfirmClosePanelProps) {
  const wording = WORDING[lifetime];
  const cancel = useRef<HTMLButtonElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const previous = document.activeElement;
    cancel.current?.focus();
    return () => {
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);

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
          <button ref={cancel} type="button" onClick={onCancel}>
            Cancel
          </button>
          <button ref={confirm} type="button" className={wording.confirmClass} onClick={onConfirm}>
            {wording.confirm}
          </button>
        </div>
      </div>
    </div>
  );
}
