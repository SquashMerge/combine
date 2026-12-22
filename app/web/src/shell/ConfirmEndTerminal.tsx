import type { ReactNode } from 'react';
import { ConfirmDialog } from './ConfirmDialog';

interface ConfirmEndTerminalProps {
  /**
   * Whether Enter was down when the question opened: the palette runs its entry on Enter, and Enter
   * on a focused ■ clicks it, so the key may still be held. Then a keyboard-made click waits for the
   * hold to end.
   */
  keyHeld?: boolean;
  children?: ReactNode;
  onConfirm: () => void;
  onCancel: () => void;
}

/** Asks before a terminal's program is stopped; stopping it can't be undone. */
export function ConfirmEndTerminal({ keyHeld = false, children, onConfirm, onCancel }: ConfirmEndTerminalProps) {
  return (
    <ConfirmDialog
      title="End terminal?"
      text="Its program will be stopped."
      confirmLabel="End"
      danger
      keyHeld={keyHeld}
      onConfirm={onConfirm}
      onCancel={onCancel}
    >{children}</ConfirmDialog>
  );
}
