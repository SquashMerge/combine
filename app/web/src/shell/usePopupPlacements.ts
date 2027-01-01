import { useCallback, useEffect, useRef, useState } from 'react';
import type { ClientStatePort } from '../ipc/port';
import type { PopupBox, PopupBoxes, PopupKind, StoredPopup } from '../model/popupBox';
import type { PopupPlacement } from './usePopupBox';

/** How long a run of arrow keys waits before its last box is written. */
export const POPUP_WRITE_MS = 300;

/**
 * Where the user left each popup, read once at start and written a moment after each change. A change
 * made before the read is done wins over it. Without a readable file the popups have their standard
 * size, and a box that can't be written lasts until the app quits. The Tracker's popup and a test's window are never in the file.
 */
export function usePopupPlacements(port: ClientStatePort): Readonly<Record<PopupKind, PopupPlacement>> {
  const [boxes, setBoxes] = useState<PopupBoxes & { tracker?: PopupBox; test?: PopupBox }>({});
  const changed = useRef(new Set<StoredPopup>());
  const timers = useRef(new Map<StoredPopup, ReturnType<typeof setTimeout>>());

  useEffect(() => {
    let live = true;
    port.loadPopups().then(
      (loaded) => {
        if (!live) return;
        const kept = Object.entries(loaded).filter(([popup]) => !changed.current.has(popup as StoredPopup));
        setBoxes((now) => ({ ...now, ...Object.fromEntries(kept) }));
      },
      (cause: unknown) => console.error("could not read the popups' places", cause),
    );
    return () => { live = false; };
  }, [port]);

  const place = useCallback((popup: PopupKind, box: PopupBox | null) => {
    setBoxes(({ [popup]: _old, ...rest }) => (box === null ? rest : { ...rest, [popup]: box }));
  }, []);
  const keep = useCallback((popup: StoredPopup, box: PopupBox | null) => {
    changed.current.add(popup);
    place(popup, box);
    clearTimeout(timers.current.get(popup));
    timers.current.set(popup, setTimeout(() => {
      port.setPopup(popup, box).catch((cause: unknown) => console.error("could not keep a popup's place", cause));
    }, POPUP_WRITE_MS));
  }, [place, port]);

  return {
    detail: { box: boxes.detail ?? null, onBox: (box) => keep('detail', box) },
    records: { box: boxes.records ?? null, onBox: (box) => keep('records', box) },
    tracker: { box: boxes.tracker ?? null, onBox: (box) => place('tracker', box) },
    test: { box: boxes.test ?? null, onBox: (box) => place('test', box) },
  };
}
