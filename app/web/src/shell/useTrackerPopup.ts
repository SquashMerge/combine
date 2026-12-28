/** Which Tracker row's popup is open (#540), and where the focus goes when it closes. */
import { useCallback, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import type { SpaceKey } from '../model/space';
import type { TrackerEntry } from '../model/tracker';
import { giveFocusTo } from './dialogFocus';

interface Opened {
  /** The row as it was pressed. */
  entry: TrackerEntry;
  from: 'rail' | 'tile';
  /** The space whose number was pressed: the popup goes through what waits there. */
  through: SpaceKey | null;
  opener: HTMLElement;
  /** What has the focus after it when the opener has gone: a space's row. */
  spaceRow: Element | null;
  /** The rail's section or the tile the row is in. */
  list: Element | null;
}

export interface TrackerPopupState {
  opened: Opened | null;
  /** `onOpen` runs first: the press ends what earlier ones still wait for. */
  openFromRail: (entry: TrackerEntry, opener: HTMLElement) => void;
  openFromTile: (entry: TrackerEntry, opener: HTMLElement) => void;
  /** Opens the first of what waits in a space, from the button with their number. */
  openWaiting: (space: SpaceKey, first: TrackerEntry, opener: HTMLElement) => void;
  /** Shows another one in its place. */
  step: (entry: TrackerEntry) => void;
  /** Closes it, gives the focus back to its row, and then does what the user pressed as from that row. */
  close: (then?: () => void) => void;
}

export function useTrackerPopup(onOpen: () => void): TrackerPopupState {
  const [opened, setOpened] = useState<Opened | null>(null);
  const newest = useRef(onOpen);
  newest.current = onOpen;
  const open = useCallback((entry: TrackerEntry, opener: HTMLElement, from: Opened['from'], through: SpaceKey | null = null) => {
    newest.current();
    setOpened({ entry, opener, from, through, list: opener.closest('.tracker, .tracker-tile'), spaceRow: opener.closest('.space-row') });
  }, []);
  const openFromRail = useCallback((entry: TrackerEntry, opener: HTMLElement) => open(entry, opener, 'rail'), [open]);
  const openFromTile = useCallback((entry: TrackerEntry, opener: HTMLElement) => open(entry, opener, 'tile'), [open]);
  const openWaiting = useCallback((space: SpaceKey, first: TrackerEntry, opener: HTMLElement) => open(first, opener, 'rail', space), [open]);
  const step = useCallback((entry: TrackerEntry) => setOpened((now) => (now === null ? null : { ...now, entry })), []);
  const close = (then?: () => void): void => {
    if (opened === null) return;
    const { entry, opener, list, spaceRow } = opened;
    // At once: the window under it takes no focus while the popup is there.
    flushSync(() => setOpened(null));
    // The row may have moved to another group since, or have gone.
    const row = [...(list?.querySelectorAll<HTMLElement>('li[data-place]') ?? [])].find((each) => each.dataset['place'] === entry.key);
    giveFocusTo(null, opener.isConnected ? opener
      : row?.querySelector('.tracker-open, .tracker-title') ?? list?.querySelector('h2 > button, .tracker-body')
        ?? spaceRow?.querySelector('.space-waiting') ?? spaceRow?.querySelector('.space-button') ?? null);
    then?.();
  };
  return { opened, openFromRail, openFromTile, openWaiting, step, close };
}
