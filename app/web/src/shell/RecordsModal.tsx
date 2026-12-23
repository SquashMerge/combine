import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import type { OpenUrlPort, PanelPort } from '../ipc/port';
import type { DecimalU64, HostId } from '../model/ids';
import type { PanelSummary } from '../model/panels';
import type { JsonObject } from '../model/records';
import { DataPanel } from '../panels/DataPanel';
import { useGlobalShortcut } from './useGlobalShortcut';

/** What Tab can stop on: the drawn panel's controls (a table's filter, a log's scroller) and the buttons. */
const TABBABLE = 'a[href], button, input, select, textarea, [tabindex]';

/** The elements inside `root` that Tab stops on, in document order. */
function tabStops(root: Element): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(TABBABLE)].filter(
    (element) =>
      element.tabIndex >= 0 && !element.matches(':disabled') && element.closest('[hidden], [inert]') === null,
  );
}

interface RecordsModalProps {
  hostId: HostId;
  space: string;
  panel: PanelSummary;
  /** Panels waiting behind this one. */
  waiting: number;
  session: number;
  connected: boolean;
  port: PanelPort;
  openUrlPort?: OpenUrlPort;
  /** The panel's stored table view state: undefined while the client state is unknown, null when none. */
  storedTable?: unknown;
  /** Stores the panel's table view state, or removes it with null. */
  onTableView?: (value: JsonObject | null) => void;
  /** The panel's stored entry of how it was left: undefined while the client state is unknown, null when none. */
  storedView?: unknown;
  /** Stores how the panel was left, or removes it with null. */
  onPanelView?: (value: JsonObject | null) => void;
  /** Close and Pin are held while the panel has an action in flight. */
  busy: boolean;
  /** Why Pin is unavailable, such as a read-only layout, or null. Closing a scratch panel never needs the layout. */
  pinBlocked: string | null;
  /** Why the last Close or Pin failed, shown here because the modal covers the tiles' error line. */
  actionError?: string | null;
  onClose: (revision: DecimalU64) => void;
  onPin: () => void;
}

/**
 * A scratch records panel over the window. Close deletes the panel, so Escape is unbound and the
 * backdrop is not a way out: only the buttons answer.
 *
 * It opens on its own when an agent's panel lands, so it never takes the focus: keys typed into a
 * terminal stay there. The user clicks a button, Tabs in, or presses Cmd+K (which can't open the
 * palette over it) to move the focus into it. Once inside, Tab cycles within it. When it goes, the
 * focus returns to where it came from, but only if the focus was inside it.
 */
export function RecordsModal({
  hostId,
  space,
  panel,
  waiting,
  session,
  connected,
  port,
  openUrlPort,
  storedTable,
  onTableView,
  storedView,
  onPanelView,
  busy,
  pinBlocked,
  actionError = null,
  onClose,
  onPin,
}: RecordsModalProps) {
  const [shown, setShown] = useState<DecimalU64 | null>(null);
  const dialog = useRef<HTMLDivElement>(null);
  // Where the focus was before it entered the modal: the element focused when the modal opened,
  // replaced by the element the focus last came in from.
  const cameFrom = useRef<Element | null>(null);

  useLayoutEffect(() => {
    cameFrom.current = document.activeElement;
    // A layout effect's cleanup runs before the modal leaves the document, so it still sees whether
    // the focus is inside it.
    return () => {
      const root = dialog.current;
      const previous = cameFrom.current;
      if (root === null || !root.contains(document.activeElement)) return;
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);

  // Cmd+K is the keyboard's way in from a terminal that keeps Tab for itself.
  const enter = useCallback(() => {
    const root = dialog.current;
    if (root !== null && !root.contains(document.activeElement)) root.focus();
  }, []);
  useGlobalShortcut('k', enter);

  function onFocus(event: React.FocusEvent) {
    const from = event.relatedTarget;
    if (from instanceof Element && !event.currentTarget.contains(from)) cameFrom.current = from;
  }

  function onKeyDown(event: React.KeyboardEvent) {
    if (event.key !== 'Tab') return;
    const stops = tabStops(event.currentTarget);
    const first = stops[0];
    const last = stops[stops.length - 1];
    if (first === undefined || last === undefined) return;
    const onDialog = document.activeElement === dialog.current;
    if (event.shiftKey && (onDialog || document.activeElement === first)) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (onDialog || document.activeElement === last)) {
      event.preventDefault();
      first.focus();
    }
  }

  const title = panel.title ?? panel.id;
  return (
    <div className="confirm-backdrop records-modal-backdrop" onKeyDown={onKeyDown} onFocus={onFocus}>
      {/* Not aria-modal: the page behind keeps the focus, and keys typed there still go there. */}
      <div
        ref={dialog}
        className="records-modal"
        role="dialog"
        aria-labelledby="records-modal-title"
        tabIndex={-1}
      >
        <h2 id="records-modal-title">{title}</h2>
        <div className="records-modal-body">
          <DataPanel
            key={`${hostId}/${space}/${panel.id}`}
            hostId={hostId}
            space={space}
            panelId={panel.id}
            focused
            entry={{ kind: 'listed', summary: panel }}
            session={session}
            connected={connected}
            port={port}
            onShownRevision={setShown}
            {...(storedTable === undefined ? {} : { storedTable })}
            {...(onTableView === undefined ? {} : { onTableView })}
            {...(storedView === undefined ? {} : { storedView })}
            {...(onPanelView === undefined ? {} : { onPanelView })}
            {...(openUrlPort === undefined ? {} : { openUrlPort })}
          />
        </div>
        <div className="records-modal-footer">
          {(waiting > 0 || pinBlocked !== null || actionError !== null) && (
            <div className="records-modal-notes">
              {actionError !== null && (
                <span className="records-modal-error" role="alert">
                  {actionError}
                </span>
              )}
              {waiting > 0 && <span className="records-modal-waiting">{waiting} more waiting</span>}
              {pinBlocked !== null && (
                <span id="records-modal-pin-blocked" className="records-modal-waiting">
                  {pinBlocked}
                </span>
              )}
            </div>
          )}
          <div className="confirm-actions">
            <button
              type="button"
              disabled={busy || pinBlocked !== null}
              onClick={onPin}
              title={pinBlocked ?? 'Keep it in the project'}
              {...(pinBlocked === null ? {} : { 'aria-describedby': 'records-modal-pin-blocked' })}
            >
              Pin
            </button>
            <button
              type="button"
              className="button-danger"
              aria-disabled={busy ? 'true' : undefined}
              onClick={() => {
                if (!busy) onClose(shown ?? panel.revision);
              }}
            >
              Close
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
