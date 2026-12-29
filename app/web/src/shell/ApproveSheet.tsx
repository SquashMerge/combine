import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import type { DetailPanelPort } from '../ipc/port';
import type { HostId } from '../model/ids';
import { type ParsedManifest, cliCanApprove, parseManifest, sheetLines } from '../model/approval';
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
  port: Pick<DetailPanelPort, 'fetchExecutionManifest' | 'approvePanel'>;
  /** Detail owns focus restoration and can withdraw the sheet without restoring focus. */
  detail?: boolean;
  /** The sheet is done: cancelled, or approved. */
  onClose: () => void;
}

/** A manifest as the sheet shows it; null when it holds something the sheet can't show. */
export interface Shown {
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

export function shownOf(manifest: ExecutionManifest, before: ParsedManifest | null): Shown {
  const parsed = parseManifest(manifest.manifest);
  const lines = sheetLines(manifest);
  if (parsed === null || lines === null) return { manifest, read: null, changed: [] };
  return { manifest, read: { parsed, lines }, changed: before === null ? [] : differences(before, parsed) };
}

/** Gives a signal that is aborted when the sheet goes, so that nothing of it is sent after that. */
export function useSheetSignal(): () => AbortSignal {
  const controller = useRef(new AbortController());
  useLayoutEffect(() => {
    // An effect can be run again for the same sheet.
    if (controller.current.signal.aborted) controller.current = new AbortController();
    return () => controller.current.abort();
  }, []);
  return useCallback(() => controller.current.signal, []);
}

export function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/**
 * What approving a plugin panel would approve: a summary in plain words, and under Details the text
 * `combine trust approve` shows. Approve sends the hash of the manifest shown here, so a manifest
 * that moved on is refused, not approved.
 */
export function ApproveSheet({ hostId, space, panel, names, port, onClose, detail }: ApproveSheetProps) {
  const [step, setStep] = useState<Step>({ kind: 'reading' });
  const sheetSignal = useSheetSignal();
  const before = useRef<ParsedManifest | null>(null);

  const read = useCallback(() => {
    setStep({ kind: 'reading' });
    const signal = sheetSignal();
    port.fetchExecutionManifest(hostId, space, panel, signal).then(
      (manifest) => {
        if (!signal.aborted) setStep({ kind: 'ready', ...shownOf(manifest, before.current) });
      },
      (cause: unknown) => {
        if (!signal.aborted) setStep({ kind: 'readFailed', message: shownError(errorText(cause)) });
      },
    );
  }, [port, hostId, space, panel, sheetSignal]);

  useEffect(() => {
    read();
  }, [read]);

  function approve({ manifest, read: shownRead, changed }: Shown) {
    const same = { manifest, read: shownRead, changed };
    setStep({ kind: 'approving', ...same });
    const signal = sheetSignal();
    port.approvePanel(hostId, space, panel, manifest.manifestHash, signal).then(
      () => {
        if (!signal.aborted) onClose();
      },
      (cause: unknown) => {
        if (signal.aborted) return;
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
    <ApprovalDialog detail={detail} step={step} onClose={onClose}
      title={<>
        Approve {name ?? (parsed === undefined ? 'this panel' : <Data value={parsed.reference} />)}
        {name !== null && parsed !== undefined && <> from the <Data value={parsed.plugin.name} /> plugin</>}?
      </>}
      body={shown !== null && shown.read !== null && <>
        {shown.changed.length > 0 && <Changed parts={shown.changed} />}
        <Summary parts={[{ tab: '', panel, execution: shown.manifest, manifest: shown.read.parsed }]} names={names} />
        <details key={shown.manifest.manifestHash}>
          <summary>Details: everything this approval covers</summary>
          <AsksAgain manifest={shown.read.parsed} everySpace={shown.manifest.everySpace} host={names.host} />
          <pre className="approve-sheet-lines">{shown.read.lines.join('\n')}</pre>
        </details>
      </>}
      state={<>
        {step.kind === 'reading' && <p role="status">Reading what this panel would run…</p>}
        {step.kind === 'readFailed' && (
          <p role="alert">Couldn&apos;t read what this panel would run: {step.message}</p>
        )}
        {shown !== null && shown.read === null && (
          <p role="alert">
            This app can&apos;t show everything this approval would cover, so you can&apos;t approve it here.{' '}
            <UpdateOr manifest={shown.manifest} host={names.host} />
          </p>
        )}
        {step.kind === 'approving' && <p role="status">Approving…</p>}
        {step.kind === 'changed' && (
          <p role="alert">This panel changed while you were reading, so nothing was approved.</p>
        )}
        {step.kind === 'failed' && <p role="alert">Couldn&apos;t approve: {step.message}</p>}
      </>}
      actions={step.kind === 'changed' || step.kind === 'readFailed' ? (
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
    />
  );
}

/** What helps with a manifest the app can't show. */
export function UpdateOr({ manifest, host }: { manifest: ExecutionManifest; host: string }) {
  if (!cliCanApprove(manifest)) return <>Update Combine to approve it.</>;
  return <>Update Combine, or run <code>combine trust approve {manifest.manifestHash}</code> on <Data value={host} />.</>;
}

/** The dialog of both approval sheets: its focus, its keys and its layout. */
export function ApprovalDialog({ detail, step, cancel: cancelText = 'Cancel', onClose, title, body, state, actions }: {
  detail?: boolean | undefined;
  /** Another value when the buttons may have changed. */
  step: unknown;
  cancel?: string;
  onClose: () => void;
  title: ReactNode;
  /** What is being approved; false until it is read. */
  body: ReactNode;
  state: ReactNode;
  /** After Cancel. */
  actions: ReactNode;
}) {
  const cancel = useRef<HTMLButtonElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const backdrop = useRef<{ pointer: number; released: boolean } | null>(null);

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
        <h2 id="approve-sheet-title">{title}</h2>
        {body !== false && (
          <div className="approve-sheet-body" role="region" aria-label="What you are approving" tabIndex={0}>{body}</div>
        )}
        <div className="approve-sheet-state">{state}</div>
        <div className="confirm-actions">
          <button ref={cancel} type="button" onClick={onClose}>
            {cancelText}
          </button>
          {actions}
        </div>
      </div>
    </div>
  );
}

const tabStops = (dialog: HTMLElement): HTMLElement[] => [...dialog.querySelectorAll<HTMLElement>(
  'button, a[href], input, select, textarea, summary, [tabindex], [contenteditable="true"]',
)].filter((item) => item.tabIndex >= 0 && !item.matches(':disabled') && viewElementIsLive(item));

/**
 * Tab in a dialog, every step of it. WebKit's own Tab passes over buttons unless macOS's keyboard
 * navigation is on, so it would leave the dialog from a control before them.
 */
export function moveTab(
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
