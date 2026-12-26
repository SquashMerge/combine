import type { HostId } from '../model/ids';
import { showFileChanges, useChangesShown } from './fileBase';

/** The tile bar's switch for the changes of a panel that follows a project file. */
export function ChangesButton({ hostId, space, panelId }: { hostId: HostId; space: string; panelId: string }) {
  const on = useChangesShown(hostId, space, panelId);
  return (
    <button type="button" aria-label="Changes" aria-pressed={on} title={on ? 'Hide what changed' : 'Show what changed since a commit'}
      onClick={() => showFileChanges(hostId, space, panelId, !on)}>
      <svg aria-hidden="true" focusable="false" width="14" height="14" viewBox="0 0 14 14" fill="none"
        stroke="currentColor" strokeWidth="1.5" strokeLinecap="round">
        <path d="M7 2v6M4 5h6M4 11.5h6" />
      </svg>
    </button>
  );
}
