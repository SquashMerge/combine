/** Which Tracker row's popup is open (#540), and where the focus goes when it closes. */
import { useCallback, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import type { TrackerEntry } from '../model/tracker';
import { giveFocusTo } from './dialogFocus';

interface Opened {
  /** The row as it was pressed. */
  entry: TrackerEntry;
  from: 'rail' | 'tile';
  opener: HTMLElement;
  /** The rail's section or the tile the row is in. */
  list: Element | null;
}

export interface TrackerPopupState {
  opened: Opened | null;
  /** `onOpen` runs first: the press ends what earlier ones still wait for. */
  openFromRail: (entry: TrackerEntry, opener: HTMLElement) => void;
  openFromTile: (entry: TrackerEntry, opener: HTMLElement) => void;
  /** Closes it, gives the focus back to its row, and then does what the user pressed as from that row. */
  close: (then?: () => void) => void;
}

export function useTrackerPopup(onOpen: () => void): TrackerPopupState {
  const [opened, setOpened] = useState<Opened | null>(null);
  const newest = useRef(onOpen);
  newest.current = onOpen;
  const open = useCallback((entry: TrackerEntry, opener: HTMLElement, from: Opened['from']) => {
    newest.current();
    setOpened({ entry, opener, from, list: opener.closest('.tracker, .tracker-tile') });
  }, []);
  const openFromRail = useCallback((entry: TrackerEntry, opener: HTMLElement) => open(entry, opener, 'rail'), [open]);
  const openFromTile = useCallback((entry: TrackerEntry, opener: HTMLElement) => open(entry, opener, 'tile'), [open]);
  const close = (then?: () => void): void => {
    if (opened === null) return;
    const { entry, opener, list } = opened;
    // At once: the window under it takes no focus while the popup is there.
    flushSync(() => setOpened(null));
    // The row may have moved to another group since, or have gone.
    const row = [...(list?.querySelectorAll<HTMLElement>('li[data-place]') ?? [])].find((each) => each.dataset['place'] === entry.key);
    giveFocusTo(null, opener.isConnected ? opener
      : row?.querySelector('.tracker-open, .tracker-title') ?? list?.querySelector('h2 > button, .tracker-body') ?? null);
    then?.();
  };
  return { opened, openFromRail, openFromTile, close };
}
