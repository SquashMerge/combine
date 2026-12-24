import { ConfirmDialog } from './ConfirmDialog';
import { shortcutLabel } from './platform';

interface ConfirmCloseTabProps {
  label: string;
  /** Whether `label` is the tab's name rather than its place, so it is quoted. */
  named: boolean;
  /** How many data panels and pinned terminals the tab holds. */
  panels: number;
  terminals: number;
  /** Whether Enter was down when the question opened; see `ConfirmDialog`. */
  keyHeld?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

function text(panels: number, terminals: number): string {
  const sentences: string[] = [];
  if (panels > 0) {
    const [count, pronoun] = panels === 1 ? ['1 panel', 'it'] : [`${panels} panels`, 'them'];
    sentences.push(`Closing it takes ${count} off the screen. You can show ${pronoun} again from ${shortcutLabel('K')}.`);
  }
  if (terminals > 0) sentences.push(terminals === 1 ? 'Its terminal keeps running.' : 'Its terminals keep running.');
  sentences.push('The tab goes away in every window that shows this space.');
  return sentences.join(' ');
}

/** Asks before a layout tab that holds something is closed. Nothing is deleted, so no danger. */
export function ConfirmCloseTab({
  label,
  named,
  panels,
  terminals,
  keyHeld = false,
  onConfirm,
  onCancel,
}: ConfirmCloseTabProps) {
  return (
    <ConfirmDialog
      title={named ? `Close tab "${label}"?` : `Close ${label}?`}
      text={text(panels, terminals)}
      confirmLabel="Close tab"
      keyHeld={keyHeld}
      onConfirm={onConfirm}
      onCancel={onCancel}
    />
  );
}
