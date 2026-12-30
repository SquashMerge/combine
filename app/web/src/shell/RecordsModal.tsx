import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { holds } from '../controls/popupFocus';
import type { OpenUrlPort, PanelPort } from '../ipc/port';
import type { DecimalU64, HostId } from '../model/ids';
import { isUnfinished } from '../model/panelThreads';
import type { PanelSummary } from '../model/panels';
import type { JsonObject } from '../model/records';
import { DataPanel } from '../panels/DataPanel';
import { RemovedText, RequestThread, useThreadEntry } from '../panels/RequestThread';
import { PopupHandles } from './PopupHandles';
import { useGlobalShortcut } from './useGlobalShortcut';
import { type PopupPlacement, usePopupBox } from './usePopupBox';
import { droppedBy } from './ConfirmClosePanel';
import { unsentComments } from './usePanelThreads';
import { type ShellThreads, sendHint } from './usePanelThreads';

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
  /** The request threads, drawn under the panel. */
  threads?: ShellThreads | undefined;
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
  /** The panel was removed while the box held text: only the text is left, to copy. */
  gone?: boolean;
  /** Another panel, removed, whose kept text is named above this one's thread. */
  removed?: string | null;
  /** Where the user left the popup. Without it the popup can't be moved. */
  placement?: PopupPlacement;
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
  threads,
  storedTable,
  onTableView,
  storedView,
  onPanelView,
  busy,
  pinBlocked,
  actionError = null,
  gone = false,
  removed = null,
  placement,
  onClose,
  onPin,
}: RecordsModalProps) {
  const [shown, setShown] = useState<DecimalU64 | null>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const popup = usePopupBox('records', dialog, placement);
  const spaceKey = useMemo(() => ({ hostId, path: space }), [hostId, space]);
  const entry = useThreadEntry(threads, spaceKey, panel.id);
  const lost = droppedBy(entry.thread?.requests.filter(isUnfinished).length ?? 0, unsentComments(entry));
  // Close asks once, in the footer, while there is something it would drop.
  const [closing, setClosing] = useState(false);
  const asking = closing && lost !== null;
  const closeButton = useRef<HTMLButtonElement>(null);
  const keepButton = useRef<HTMLButtonElement>(null);
  const focusAfter = useRef<'keep' | 'close' | null>(null);
  useLayoutEffect(() => {
    if (focusAfter.current === 'keep' && asking) keepButton.current?.focus();
    else if (focusAfter.current === 'close' && !asking) closeButton.current?.focus();
    else return;
    focusAfter.current = null;
  }, [asking]);
  if (closing && lost === null) setClosing(false);
  // Where the focus was before it entered the modal: the element focused when the modal opened,
  // replaced by the element the focus last came in from.
  const cameFrom = useRef<Element | null>(null);
  // Whether a button of this modal is why it goes, and not something that arrived.
  const byUser = useRef(false);
  useLayoutEffect(() => {
    if (actionError !== null) byUser.current = false;
  }, [actionError]);

  useLayoutEffect(() => {
    cameFrom.current = document.activeElement;
    // A layout effect's cleanup runs before the modal leaves the document, so it still sees whether
    // the focus is inside it.
    return () => {
      const root = dialog.current;
      const previous = cameFrom.current;
      if (root === null || !holds(root, document.activeElement)) return;
      if (!(previous instanceof HTMLElement) || !previous.isConnected) return;
      // What arrives never hands a terminal the keys the user is typing here.
      if (byUser.current || previous.closest('.terminal-panel, .xterm') === null) previous.focus();
    };
  }, []);

  // Cmd+K is the keyboard's way in from a terminal that keeps Tab for itself.
  const enter = useCallback(() => {
    const root = dialog.current;
    if (root !== null && !holds(root, document.activeElement)) root.focus();
  }, []);
  useGlobalShortcut('k', enter);

  function onFocus(event: React.FocusEvent) {
    const from = event.relatedTarget;
    if (from instanceof Element && !holds(event.currentTarget, from)) cameFrom.current = from;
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
        {...popup.props}
        role="dialog"
        aria-labelledby="records-modal-title"
        tabIndex={-1}
      >
        <h2 id="records-modal-title" data-popup-header>{title}</h2>
        <div className="records-modal-body">
          {gone ? (
            <p role="status">This panel is gone.</p>
          ) : (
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
          )}
        </div>
        {threads !== undefined && removed !== null && (
          <RemovedText threads={threads} space={spaceKey} panel={removed} />
        )}
        {threads !== undefined && (
          <RequestThread threads={threads} space={spaceKey} panel={panel.id} title={title} offline={null} sendHint={sendHint()} asks />
        )}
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
          {asking && (
            <span className="records-modal-error" role="status">
              Closing also drops {lost}
            </span>
          )}
          {asking ? (
            <div className="confirm-actions">
              <button
                ref={keepButton}
                type="button"
                onClick={(event) => {
                  if (document.activeElement === event.currentTarget) focusAfter.current = 'close';
                  setClosing(false);
                }}
              >
                Keep open
              </button>
              <button
                type="button"
                className="button-danger"
                aria-disabled={busy ? 'true' : undefined}
                onClick={() => {
                  if (busy) return;
                  byUser.current = true;
                  onClose(shown ?? panel.revision);
                }}
              >
                Close anyway
              </button>
            </div>
          ) : gone ? (
            <div className="confirm-actions">
              <button
                type="button"
                onClick={() => {
                  byUser.current = true;
                  onClose(panel.revision);
                }}
              >
                Close
              </button>
            </div>
          ) : (
            <div className="confirm-actions">
              <button
                type="button"
                disabled={busy || pinBlocked !== null}
                onClick={() => {
                  byUser.current = true;
                  onPin();
                }}
                title={pinBlocked ?? 'Keep it in the project'}
                {...(pinBlocked === null ? {} : { 'aria-describedby': 'records-modal-pin-blocked' })}
              >
                Pin
              </button>
              <button
                ref={closeButton}
                type="button"
                className="button-danger"
                aria-disabled={busy ? 'true' : undefined}
                onClick={(event) => {
                  if (busy) return;
                  if (lost === null) {
                    byUser.current = true;
                    onClose(shown ?? panel.revision);
                    return;
                  }
                  if (document.activeElement === event.currentTarget) focusAfter.current = 'keep';
                  setClosing(true);
                }}
              >
                Close
              </button>
            </div>
          )}
        </div>
        <PopupHandles onKeyDown={popup.onGripKeyDown} />
      </div>
    </div>
  );
}
