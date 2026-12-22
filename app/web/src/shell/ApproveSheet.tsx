import { useCallback, useEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type { PanelPort } from '../ipc/port';
import type { HostId } from '../model/ids';
import { sheetLines } from '../model/approval';
import { type ExecutionManifest, PanelRequestError } from '../model/panels';
import { viewElementIsLive } from '../renderers/view/viewEvents';

interface ApproveSheetProps {
  hostId: HostId;
  space: string;
  panel: string;
  port: Pick<PanelPort, 'fetchExecutionManifest' | 'approvePanel'>;
  /** Detail owns focus restoration and can withdraw the sheet without restoring focus. */
  detail?: boolean;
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
export function ApproveSheet({ hostId, space, panel, port, onClose, detail }: ApproveSheetProps) {
  const [step, setStep] = useState<Step>({ kind: 'reading' });
  const cancel = useRef<HTMLButtonElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const backdrop = useRef<{ pointer: number; released: boolean } | null>(null);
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
      if (!detail && previous instanceof HTMLElement) previous.focus();
    };
  }, [detail]);
  useEffect(() => {
    if (!detail) return;
    function onKey(event: globalThis.KeyboardEvent) {
      if (event.defaultPrevented || (event.target instanceof Node && dialog.current?.contains(event.target))) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        onClose();
      } else trapDialogTab(event, dialog.current, cancel.current);
    }
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [detail, onClose]);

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
      className={detail ? 'confirm-backdrop detail-approval-backdrop' : 'confirm-backdrop'}
      onKeyDown={(event) => {
        if (event.defaultPrevented) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          if (detail) event.stopPropagation();
          onClose();
        } else if (detail) trapDialogTab(event, dialog.current, cancel.current);
      }}
      onPointerDown={detail ? (event) => {
        backdrop.current = event.button === 0 && event.target === event.currentTarget
          ? { pointer: event.pointerId, released: false } : null;
      } : undefined}
      onPointerUp={detail ? (event) => {
        const attempt = backdrop.current;
        if (attempt !== null) attempt.released = attempt.pointer === event.pointerId && event.target === event.currentTarget;
      } : undefined}
      onPointerCancel={detail ? () => { backdrop.current = null; } : undefined}
      onClick={(event) => {
        if (event.target !== event.currentTarget) return;
        if (!detail) { onClose(); return; }
        event.preventDefault();
        event.stopPropagation();
        const close = backdrop.current?.released === true;
        backdrop.current = null;
        if (close) onClose();
      }}
    >
      <div
        ref={dialog}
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

/** Only the top dialog receives Tab; negative tab stops can still be focused explicitly. */
export function trapDialogTab(
  event: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'defaultPrevented' | 'preventDefault'>,
  dialog: HTMLElement | null,
  fallback: HTMLElement | null,
): void {
  if (event.key !== 'Tab' || event.defaultPrevented || dialog === null) return;
  const candidates = [...dialog.querySelectorAll<HTMLElement>(
    'button, a[href], input, select, textarea, summary, [tabindex], [contenteditable="true"]',
  )].filter((item) => item.tabIndex >= 0 && !item.matches(':disabled') && viewElementIsLive(item));
  const first = candidates[0];
  const last = candidates.at(-1);
  const active = document.activeElement;
  if (first === undefined || !candidates.some((item) => item === active)
    || (event.shiftKey ? active === first : active === last)) {
    event.preventDefault();
    (event.shiftKey ? last ?? fallback : first ?? fallback)?.focus();
  }
}
