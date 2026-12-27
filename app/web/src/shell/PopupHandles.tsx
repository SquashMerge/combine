import { POPUP_EDGES } from '../model/popupBox';
import type { PopupBoxHandlers } from './usePopupBox';

/**
 * What resizes a popup: its edges and corners for the pointer, and for the keyboard a grip in the lower
 * right corner, seen while it has the focus. Last in the popup, so it is the last stop of Tab.
 */
export function PopupHandles({ onKeyDown }: { onKeyDown: PopupBoxHandlers['onGripKeyDown'] }) {
  if (onKeyDown === null) return null;
  return (
    <>
      {POPUP_EDGES.map((edge) => <div key={edge} className="popup-edge" data-popup-edge={edge} aria-hidden="true" />)}
      <button
        type="button"
        className="popup-grip"
        aria-label="Move or resize"
        title="Arrow keys resize, Alt+arrow keys move, Shift takes bigger steps, Home restores the standard size"
        onKeyDown={onKeyDown}
      >
        <svg viewBox="0 0 12 12" width="12" height="12" aria-hidden="true">
          <path d="M11 3 3 11M11 7.5 7.5 11" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" fill="none" />
        </svg>
      </button>
    </>
  );
}
