import { useCallback, useEffect, useRef, useState } from 'react';
import type { PanelPort } from '../ipc/port';
import type { HostId } from '../model/ids';
import { sheetLines } from '../model/approval';
import { type ExecutionManifest, PanelRequestError } from '../model/panels';

interface ApproveSheetProps {
  hostId: HostId;
  space: string;
  panel: string;
  port: PanelPort;
  /** The sheet is done: cancelled, or approved. */
  onClose: () => void;
}

type Step =
  | { kind: 'reading' }
  | { kind: 'readFailed'; message: string }
  | { kind: 'ready'; manifest: ExecutionManifest; lines: string[] | null }
  | { kind: 'approving'; manifest: ExecutionManifest; lines: string[] | null }
  | { kind: 'changed'; manifest: ExecutionManifest; lines: string[] | null }
  | { kind: 'failed'; manifest: ExecutionManifest; lines: string[] | null; message: string };

const MANIFEST_CHANGED = "The panel's execution manifest changed since it was shown.";

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/**
 * What approving a plugin panel would approve, as `combine trust approve` shows it. Approve sends
 * the hash of the manifest shown here, so a manifest that moved on is refused, not approved.
 */
export function ApproveSheet({ hostId, space, panel, port, onClose }: ApproveSheetProps) {
  const [step, setStep] = useState<Step>({ kind: 'reading' });
  const cancel = useRef<HTMLButtonElement>(null);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  useEffect(() => {
    const previous = document.activeElement;
    cancel.current?.focus();
    return () => {
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);

  const read = useCallback(() => {
    setStep({ kind: 'reading' });
    port.fetchExecutionManifest(hostId, space, panel).then(
      (manifest) => {
        if (mounted.current) setStep({ kind: 'ready', manifest, lines: sheetLines(manifest) });
      },
      (cause: unknown) => {
        if (mounted.current) setStep({ kind: 'readFailed', message: errorText(cause) });
      },
    );
  }, [port, hostId, space, panel]);

  useEffect(() => {
    read();
  }, [read]);

  function approve(manifest: ExecutionManifest, lines: string[] | null) {
    setStep({ kind: 'approving', manifest, lines });
    port.approvePanel(hostId, space, panel, manifest.manifestHash).then(
      () => {
        if (mounted.current) onClose();
      },
      (cause: unknown) => {
        if (!mounted.current) return;
        if (cause instanceof PanelRequestError && cause.code === 'manifest_changed') {
          setStep({ kind: 'changed', manifest, lines });
        } else {
          setStep({ kind: 'failed', manifest, lines, message: errorText(cause) });
        }
      },
    );
  }

  const shown = 'manifest' in step ? step : null;
  const approving = step.kind === 'approving';
  const canApprove = (step.kind === 'ready' || step.kind === 'failed') && step.lines !== null;
  return (
    <div
      className="confirm-backdrop"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          onClose();
        }
      }}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        className="confirm-close approve-sheet"
        role="dialog"
        aria-modal="true"
        aria-labelledby="approve-sheet-title"
      >
        <h2 id="approve-sheet-title">Approve panel</h2>
        {step.kind === 'reading' && <p role="status">Reading the execution manifest…</p>}
        {step.kind === 'readFailed' && <p role="alert">Couldn&apos;t read the manifest: {step.message}</p>}
        {shown !== null && shown.lines !== null && (
          <pre className="approve-sheet-lines">{shown.lines.join('\n')}</pre>
        )}
        {shown !== null && shown.lines === null && (
          <p role="alert">
            The daemon&apos;s manifest for this panel can&apos;t be shown here; approve it with{' '}
            <code>combine trust approve {shown.manifest.manifestHash}</code>.
          </p>
        )}
        {approving && <p role="status">Approving…</p>}
        {step.kind === 'changed' && <p role="alert">{MANIFEST_CHANGED}</p>}
        {step.kind === 'failed' && <p role="alert">Couldn&apos;t approve: {step.message}</p>}
        <div className="confirm-actions">
          <button ref={cancel} type="button" onClick={onClose}>
            Cancel
          </button>
          {step.kind === 'changed' || step.kind === 'readFailed' ? (
            <button type="button" onClick={read}>
              {step.kind === 'changed' ? 'Show the new manifest' : 'Try again'}
            </button>
          ) : (
            <button
              type="button"
              disabled={!canApprove || approving}
              onClick={() => {
                if (shown !== null) approve(shown.manifest, shown.lines);
              }}
            >
              Approve
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
