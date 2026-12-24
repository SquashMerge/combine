import type { PanelLifetime } from '../model/panels';
import { ConfirmDialog } from './ConfirmDialog';
import { shortcutLabel } from './platform';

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
  /** How many requests on a scratch panel its close would drop unfinished. */
  unfinished?: number;
  onConfirm: () => void;
  onCancel: () => void;
}

const WORDING = {
  scratch: {
    title: 'Close scratch panel?',
    text: (label: string) =>
      `Closing ${label} deletes its content, and it can't be restored. Pin it first to keep it in the project.`,
    confirm: 'Close and delete',
    danger: true,
  },
  persistent: {
    title: 'Close panel?',
    text: (label: string) =>
      `Closing ${label} takes it off the screen. Its files stay in the project, and you can reopen it from ${shortcutLabel('K')}.`,
    confirm: 'Close',
    danger: false,
  },
} as const;

/** Asks before a panel is closed: a scratch close deletes its content, a persistent one hides it. */
export function ConfirmClosePanel({
  label,
  lifetime,
  keyHeld = false,
  unfinished = 0,
  onConfirm,
  onCancel,
}: ConfirmClosePanelProps) {
  const wording = WORDING[lifetime];
  const drops = lifetime === 'scratch' && unfinished > 0
    ? ` It also drops ${unfinished} unfinished ${unfinished === 1 ? 'request' : 'requests'}.`
    : '';
  return (
    <ConfirmDialog
      title={wording.title}
      text={`${wording.text(label)}${drops}`}
      confirmLabel={wording.confirm}
      danger={wording.danger}
      keyHeld={keyHeld}
      onConfirm={onConfirm}
      onCancel={onCancel}
    />
  );
}
