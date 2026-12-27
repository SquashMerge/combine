import { useCallback, useEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type { PanelPort } from '../ipc/port';
import type { HostId } from '../model/ids';
import { type ParsedManifest, parseManifest, sheetLines } from '../model/approval';
import { type Difference, differences } from '../model/approvalSummary';
import { type ExecutionManifest, PanelRequestError } from '../model/panels';
import { isOnTop } from '../panels/RecordSheet';
import { shownError } from '../panels/dataPanelView';
import { viewElementIsLive } from '../renderers/view/viewEvents';
import { type ApprovalNames, AsksAgain, Changed, Data, Summary, panelName } from './ApprovalSummary';

interface ApproveSheetProps {
  hostId: HostId;
  space: string;
  panel: string;
  /** The panel's own title is asked for by `panel`. */
  names: ApprovalNames;
  port: Pick<PanelPort, 'fetchExecutionManifest' | 'approvePanel'>;
  /** Detail owns focus restoration and can withdraw the sheet without restoring focus. */
  detail?: boolean;
  /** The sheet is done: cancelled, or approved. */
  onClose: () => void;
}

/** A manifest as the sheet shows it; null when it holds something the sheet can't show. */
interface Shown {
  manifest: ExecutionManifest;
  read: { parsed: ParsedManifest; lines: string[] } | null;
  /** What differs from the version the user was shown before, after a refused approval. */
  changed: Difference[];
}

type Step =
  | { kind: 'reading' }
  | { kind: 'readFailed'; message: string }
  | ({ kind: 'ready' | 'approving' | 'changed' } & Shown)
  | ({ kind: 'failed'; message: string } & Shown);

function shownOf(manifest: ExecutionManifest, before: ParsedManifest | null): Shown {
  const parsed = parseManifest(manifest.manifest);
  const lines = sheetLines(manifest);
  if (parsed === null || lines === null) return { manifest, read: null, changed: [] };
  return { manifest, read: { parsed, lines }, changed: before === null ? [] : differences(before, parsed) };
}

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/**
 * What approving a plugin panel would approve: a summary in plain words, and under Details the text
 * `combine trust approve` shows. Approve sends the hash of the manifest shown here, so a manifest
 * that moved on is refused, not approved.
 */
export function ApproveSheet({ hostId, space, panel, names, port, onClose, detail }: ApproveSheetProps) {
  const [step, setStep] = useState<Step>({ kind: 'reading' });
  const cancel = useRef<HTMLButtonElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const backdrop = useRef<{ pointer: number; released: boolean } | null>(null);
  const mounted = useRef(true);
  const before = useRef<ParsedManifest | null>(null);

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
    // Keys from inside are the backdrop's below. These come from a focus that was lost.
    function onKey(event: globalThis.KeyboardEvent) {
      const sheet = dialog.current;
      if (event.defaultPrevented || sheet === null || (event.target instanceof Node && sheet.contains(event.target)) || !isOnTop(sheet)) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        onClose();
      } else if (detail || document.activeElement === document.body) moveTab(event, sheet);
    }
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [detail, onClose]);

  // A button that is disabled or replaced drops the focus, and a placed panel's sheet only hears Escape from inside.
  useEffect(() => {
    const active = document.activeElement;
    if (dialog.current === null || !isOnTop(dialog.current)) return;
    if (active === document.body || (active?.matches(':disabled') && dialog.current.contains(active))) dialog.current.focus();
  }, [step]);

  const read = useCallback(() => {
    setStep({ kind: 'reading' });
    port.fetchExecutionManifest(hostId, space, panel).then(
      (manifest) => {
        if (mounted.current) setStep({ kind: 'ready', ...shownOf(manifest, before.current) });
      },
      (cause: unknown) => {
        if (mounted.current) setStep({ kind: 'readFailed', message: shownError(errorText(cause)) });
      },
    );
  }, [port, hostId, space, panel]);

  useEffect(() => {
    read();
  }, [read]);

  function approve({ manifest, read: shownRead, changed }: Shown) {
    const same = { manifest, read: shownRead, changed };
    setStep({ kind: 'approving', ...same });
    port.approvePanel(hostId, space, panel, manifest.manifestHash).then(
      () => {
        if (mounted.current) onClose();
      },
      (cause: unknown) => {
        if (!mounted.current) return;
        if (cause instanceof PanelRequestError && cause.code === 'manifest_changed') {
          before.current = shownRead?.parsed ?? null;
          setStep({ kind: 'changed', ...same });
        } else {
          setStep({ kind: 'failed', ...same, message: shownError(errorText(cause)) });
        }
      },
    );
  }

  const shown = 'manifest' in step ? step : null;
  const approving = step.kind === 'approving';
  const canApprove = (step.kind === 'ready' || step.kind === 'failed') && step.read !== null;
  const parsed = shown?.read?.parsed;
  const name = panelName(panel, names.panel(panel));
  return (
    <div
      className={detail ? 'confirm-backdrop detail-approval-backdrop' : 'confirm-backdrop'}
      onKeyDown={(event) => {
        if (event.defaultPrevented) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          if (detail) event.stopPropagation();
          onClose();
        } else moveTab(event, dialog.current);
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
        tabIndex={-1}
        aria-modal="true"
        aria-labelledby="approve-sheet-title"
      >
        <h2 id="approve-sheet-title">
          Approve {name ?? (parsed === undefined ? 'this panel' : <Data value={parsed.reference} />)}
          {name !== null && parsed !== undefined && <> from the <Data value={parsed.plugin.name} /> plugin</>}?
        </h2>
        {shown !== null && shown.read !== null && (
          <div className="approve-sheet-body" role="region" aria-label="What you are approving" tabIndex={0}>
            {shown.changed.length > 0 && <Changed parts={shown.changed} />}
            <Summary panel={panel} execution={shown.manifest} manifest={shown.read.parsed} names={names} />
            <details key={shown.manifest.manifestHash}>
              <summary>Details: everything this approval covers</summary>
              <AsksAgain manifest={shown.read.parsed} />
              <pre className="approve-sheet-lines">{shown.read.lines.join('\n')}</pre>
            </details>
          </div>
        )}
        <div className="approve-sheet-state">
          {step.kind === 'reading' && <p role="status">Reading what this panel would run…</p>}
          {step.kind === 'readFailed' && (
            <p role="alert">Couldn&apos;t read what this panel would run: {step.message}</p>
          )}
          {shown !== null && shown.read === null && (
            <p role="alert">
              This app can&apos;t show everything this approval would cover, so you can&apos;t approve it here. Update
              Combine, or run <code>combine trust approve {shown.manifest.manifestHash}</code> on{' '}
              <Data value={names.host} />.
            </p>
          )}
          {step.kind === 'approving' && <p role="status">Approving…</p>}
          {step.kind === 'changed' && (
            <p role="alert">This panel changed while you were reading, so nothing was approved.</p>
          )}
          {step.kind === 'failed' && <p role="alert">Couldn&apos;t approve: {step.message}</p>}
        </div>
        <div className="confirm-actions">
          <button ref={cancel} type="button" onClick={onClose}>
            Cancel
          </button>
          {step.kind === 'changed' || step.kind === 'readFailed' ? (
            <button type="button" onClick={read}>
              {step.kind === 'changed' ? 'Show the new version' : 'Try again'}
            </button>
          ) : (
            <button
              type="button"
              disabled={!canApprove || approving}
              onClick={() => {
                if (shown !== null) approve(shown);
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

const tabStops = (dialog: HTMLElement): HTMLElement[] => [...dialog.querySelectorAll<HTMLElement>(
  'button, a[href], input, select, textarea, summary, [tabindex], [contenteditable="true"]',
)].filter((item) => item.tabIndex >= 0 && !item.matches(':disabled') && viewElementIsLive(item));

/**
 * Tab in the sheet, every step of it. WebKit's own Tab passes over buttons unless macOS's keyboard
 * navigation is on, so it would leave the sheet from a control before them.
 */
function moveTab(
  event: Pick<globalThis.KeyboardEvent, 'key' | 'shiftKey' | 'ctrlKey' | 'metaKey' | 'preventDefault'>,
  dialog: HTMLElement | null,
): void {
  if (event.key !== 'Tab' || event.ctrlKey || event.metaKey || dialog === null) return;
  event.preventDefault();
  const stops = tabStops(dialog);
  const at = stops.findIndex((item) => item === document.activeElement);
  const next = event.shiftKey ? stops[at - 1] ?? stops.at(-1) : stops[at + 1] ?? stops[0];
  (next ?? dialog).focus();
}

/** Only the top dialog receives Tab; negative tab stops can still be focused explicitly. */
export function trapDialogTab(
  event: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'defaultPrevented' | 'preventDefault'>,
  dialog: HTMLElement | null,
  fallback: HTMLElement | null,
): void {
  if (event.key !== 'Tab' || event.defaultPrevented || dialog === null) return;
  const candidates = tabStops(dialog);
  const first = candidates[0];
  const last = candidates.at(-1);
  const active = document.activeElement;
  if (first === undefined || !candidates.some((item) => item === active)
    || (event.shiftKey ? active === first : active === last)) {
    event.preventDefault();
    (event.shiftKey ? last ?? fallback : first ?? fallback)?.focus();
  }
}
