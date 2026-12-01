import { useEffect, useRef, useState } from 'react';
import type { OpenUrlPort, PanelPort } from '../ipc/port';
import type { DecimalU64, HostId } from '../model/ids';
import type { PanelSummary } from '../model/panels';
import { DataPanel } from '../panels/DataPanel';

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
  /** Close and Pin are held while the panel has an action in flight, or the layout can't be changed. */
  busy: boolean;
  onClose: (revision: DecimalU64) => void;
  onPin: () => void;
}

/**
 * A scratch records panel over the window. Close deletes the panel, so Escape is unbound and the
 * backdrop is not a way out: only the buttons answer.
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
  busy,
  onClose,
  onPin,
}: RecordsModalProps) {
  const [shown, setShown] = useState<DecimalU64 | null>(null);
  const pin = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const previous = document.activeElement;
    pin.current?.focus();
    return () => {
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);

  function onKeyDown(event: React.KeyboardEvent) {
    if (event.key !== 'Tab') return;
    const buttons = [...event.currentTarget.querySelectorAll<HTMLElement>('button:not(:disabled)')];
    const first = buttons[0];
    const last = buttons[buttons.length - 1];
    if (first === undefined || last === undefined) return;
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  }

  const title = panel.title ?? panel.id;
  return (
    <div className="confirm-backdrop records-modal-backdrop" onKeyDown={onKeyDown}>
      <div
        className="records-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="records-modal-title"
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
            {...(openUrlPort === undefined ? {} : { openUrlPort })}
          />
        </div>
        <div className="records-modal-footer">
          {waiting > 0 && <span className="records-modal-waiting">{waiting} more waiting</span>}
          <div className="confirm-actions">
            <button
              ref={pin}
              type="button"
              disabled={busy}
              onClick={onPin}
              title="Keep it in the project"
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
