import { useCallback, useEffect, useRef, useState } from 'react';
import type { ClientStatePort } from '../ipc/port';
import type { PopupBox, PopupBoxes, PopupKind } from '../model/popupBox';
import type { PopupPlacement } from './usePopupBox';

/** How long a run of arrow keys waits before its last box is written. */
export const POPUP_WRITE_MS = 300;

/**
 * Where the user left each popup, read once at start and written a moment after each change. A change
 * made before the read is done wins over it. Without a readable file the popups have their standard
 * size, and a box that can't be written lasts until the app quits.
 */
export function usePopupPlacements(port: ClientStatePort): Readonly<Record<PopupKind, PopupPlacement>> {
  const [boxes, setBoxes] = useState<PopupBoxes>({});
  const changed = useRef(new Set<PopupKind>());
  const timers = useRef(new Map<PopupKind, ReturnType<typeof setTimeout>>());

  useEffect(() => {
    let live = true;
    port.loadPopups().then(
      (loaded) => {
        if (!live) return;
        const kept = Object.entries(loaded).filter(([popup]) => !changed.current.has(popup as PopupKind));
        setBoxes((now) => ({ ...now, ...Object.fromEntries(kept) }));
      },
      (cause: unknown) => console.error("could not read the popups' places", cause),
    );
    return () => { live = false; };
  }, [port]);

  const keep = useCallback((popup: PopupKind, box: PopupBox | null) => {
    changed.current.add(popup);
    setBoxes(({ [popup]: _old, ...rest }) => (box === null ? rest : { ...rest, [popup]: box }));
    clearTimeout(timers.current.get(popup));
    timers.current.set(popup, setTimeout(() => {
      port.setPopup(popup, box).catch((cause: unknown) => console.error("could not keep a popup's place", cause));
    }, POPUP_WRITE_MS));
  }, [port]);

  return {
    detail: { box: boxes.detail ?? null, onBox: (box) => keep('detail', box) },
    records: { box: boxes.records ?? null, onBox: (box) => keep('records', box) },
  };
}
