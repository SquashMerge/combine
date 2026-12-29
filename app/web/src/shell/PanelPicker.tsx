import { useEffect, useId, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent } from 'react';
import type { HostId } from '../model/ids';
import type { PanelTypeListing, SettingsListing, SpacePlugins } from '../model/panels';
import { builtInDescription, isBuiltInPanel } from '../model/builtInPanels';
import { PAGE_LINE } from '../model/approval';
import { builtInGroups, drawsOwnPage, neededParams, pickerGroups, typeToPlace } from '../model/pluginPicker';
import type { PanelPort } from '../ipc/port';
import { PanelParamsForm } from './PanelParamsForm';
import { addButtonOf, giveFocusTo } from './dialogFocus';
import './panelPicker.css';

interface PanelPickerProps {
  hostId: HostId;
  space: string;
  /** The tile the panel is placed in. */
  tile: string;
  /** The element that had the focus before the dialog was asked for; the focus returns to it on cancel. Defaults to the focused element at mount. */
  opener?: Element | null;
  /** The space's listing as the host last sent it; null until it has. */
  listing: SpacePlugins | null;
  port: PanelPort;
  /**
   * Whether Enter was down when the picker opened: the palette runs its entry on Enter, and Enter on
   * a focused button clicks it, so the key may still be held. Then a keyboard-made click waits for
   * the hold to end.
   */
  keyHeld?: boolean;
  /** The panel type that was asked for already, by its reference: the dialog starts as if it was picked. */
  type?: string | undefined;
  /** Why nothing can be placed yet, such as a tile still being split off; null when placing is fine. */
  waiting?: string | null;
  onPlaced: (panel: string) => void;
  onClose: () => void;
  /** Offered where no plugin is installed; it replaces the picker with the Plugins screen. */
  onOpenPlugins?: () => void;
}

type Step = { kind: 'list' } | { kind: 'form'; type: PanelTypeListing; settings: SettingsListing };

const FOCUSABLE =
  'button, input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled])';

function isActivationKey(key: string): boolean {
  return key === 'Enter' || key === ' ';
}

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Where a type of the dialog's plugins stands in the latest listing: its refusal, or null when it can be placed. */
function refusalFor(listing: SpacePlugins | null, reference: string): string | null {
  if (isBuiltInPanel(reference)) return null;
  for (const plugin of listing?.plugins ?? []) {
    if (plugin.types.some((type) => type.reference === reference)) {
      return plugin.availability === 'available' ? null : (plugin.message ?? 'The plugin is not available.');
    }
  }
  return 'The plugin is no longer listed.';
}

/**
 * The "Add a panel" dialog: the space's plugin panel types grouped by plugin, then a form for
 * what a type needs. It takes the focus only when a gesture opens it, and gives it back on close.
 */
export function PanelPicker({
  hostId,
  space,
  tile,
  opener: openerProp,
  listing,
  port,
  keyHeld = false,
  type: asked,
  waiting = null,
  onPlaced,
  onClose,
  onOpenPlugins,
}: PanelPickerProps) {
  const titleId = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const opener = useRef<Element | null>(openerProp ?? null);
  const mounted = useRef(true);
  const backed = useRef(false);
  const heldKey = useRef(keyHeld);
  const [holding, setHolding] = useState(keyHeld);
  const [step, setStep] = useState<Step>({ kind: 'list' });
  const [placing, setPlacing] = useState<string | null>(null);
  const [formBusy, setFormBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);

  const busy = placing !== null || formBusy;
  const loading = listing === null || listing.settings.state === 'loading';
  const groups = listing === null ? [] : [...pickerGroups(listing), ...builtInGroups()];
  const noPlugins = listing !== null && pickerGroups(listing).length === 0;

  useEffect(() => {
    mounted.current = true;
    opener.current ??= document.activeElement;
    const first = dialog.current?.querySelector<HTMLElement>('[data-picker-option]:not([aria-disabled="true"])');
    (first ?? cancel.current)?.focus();
    return () => {
      mounted.current = false;
    };
  }, []);

  // Back from the form lands on the list: the first enabled option, else Cancel, as on open.
  useEffect(() => {
    if (step.kind !== 'list' || !backed.current) return;
    backed.current = false;
    const first = dialog.current?.querySelector<HTMLElement>('[data-picker-option]:not([aria-disabled="true"])');
    (first ?? cancel.current)?.focus();
  }, [step]);

  // The release of Enter, or a fresh press of an activation key (not an auto-repeat), ends the hold;
  // other keys, such as a modifier let go, don't. Capture runs before a focused button turns the
  // keydown into a click.
  useEffect(() => {
    if (!holding) return;
    function release() {
      heldKey.current = false;
      setHolding(false);
    }
    function onKeyDown(event: globalThis.KeyboardEvent) {
      if (!event.repeat && isActivationKey(event.key)) release();
    }
    function onKeyUp(event: globalThis.KeyboardEvent) {
      if (event.key === 'Enter') release();
    }
    window.addEventListener('blur', release);
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('keyup', onKeyUp, true);
    return () => {
      window.removeEventListener('blur', release);
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('keyup', onKeyUp, true);
    };
  }, [holding]);

  function cancelPicker() {
    if (busy) return;
    giveFocusTo(dialog.current, opener.current);
    onClose();
  }

  function placed(panel: string) {
    if (!mounted.current) return;
    giveFocusTo(dialog.current, addButtonOf(tile) ?? opener.current);
    onPlaced(panel);
  }

  async function pick(type: PanelTypeListing) {
    if (busy || listing === null) return;
    const { settings } = listing;
    setFailure(null);
    if (neededParams(type, settings).length > 0) {
      setStep({ kind: 'form', type, settings });
      return;
    }
    if (waiting !== null) return;
    setPlacing(type.title);
    try {
      const panel = await port.createAndPlace(hostId, space, type.reference, {}, type.title, tile);
      if (!mounted.current) return;
      placed(panel);
    } catch (error) {
      if (!mounted.current) return;
      setPlacing(null);
      setFailure(`Couldn't place ${type.title}: ${failureText(error)}`);
    }
  }

  const started = useRef(false);
  useEffect(() => {
    if (asked === undefined || started.current) return;
    started.current = true;
    const type = typeToPlace(listing, asked);
    if (type !== null) void pick(type);
  }, []);

  /** A click the keyboard made (`detail` 0) while the opening key is still held is not an answer. */
  function heldKeyClick(event: MouseEvent<HTMLButtonElement>): boolean {
    return heldKey.current && event.detail === 0;
  }

  /** An auto-repeated activation key never answers: an answer takes its own press. */
  function onButtonKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.repeat && isActivationKey(event.key)) event.preventDefault();
  }

  function onKeyDown(event: KeyboardEvent) {
    const root = dialog.current;
    if (event.key === 'Escape') {
      event.preventDefault();
      cancelPicker();
      return;
    }
    if (root === null) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      const options = [...root.querySelectorAll<HTMLElement>('[data-picker-option]')];
      const at = options.indexOf(document.activeElement as HTMLElement);
      // The dialog itself has the focus after a press on its own text: start from the end.
      if (options.length === 0 || (at < 0 && document.activeElement !== root)) return;
      event.preventDefault();
      const down = event.key === 'ArrowDown';
      const from = at < 0 && !down ? 0 : at;
      const next = (from + (down ? 1 : options.length - 1)) % options.length;
      options[next]?.focus();
      return;
    }
    if (event.key !== 'Tab') return;
    const stops = [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => el.tabIndex >= 0);
    if (stops.length === 0) return;
    event.preventDefault();
    const at = stops.indexOf(document.activeElement as HTMLElement);
    const delta = event.shiftKey ? -1 : 1;
    const next = at < 0 ? (event.shiftKey ? stops.length - 1 : 0) : (at + delta + stops.length) % stops.length;
    stops[next]?.focus();
  }

  const cancelButton = (
    <button
      ref={cancel}
      type="button"
      aria-disabled={busy}
      onKeyDown={onButtonKeyDown}
      onClick={(event) => {
        if (heldKeyClick(event)) return;
        cancelPicker();
      }}
    >
      Cancel
    </button>
  );

  return (
    <div
      className="confirm-backdrop"
      onKeyDown={onKeyDown}
      onClick={(event) => {
        if (event.target === event.currentTarget) cancelPicker();
      }}
    >
      <div
        ref={dialog}
        className="panel-picker"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
      >
        <h2 id={titleId}>Add a panel</h2>
        {step.kind === 'form' ? (
          <PanelParamsForm
            hostId={hostId}
            space={space}
            tile={tile}
            type={step.type}
            settings={step.settings}
            port={port}
            unavailable={refusalFor(listing, step.type.reference)}
            waiting={waiting}
            cancel={cancelButton}
            onPlaced={placed}
            onBack={() => {
              backed.current = true;
              setStep({ kind: 'list' });
            }}
            onBusy={setFormBusy}
          />
        ) : (
          <>
            {loading && <p className="panel-picker-note">Reading the space's plugins and settings…</p>}
            {noPlugins && (
              <p className="panel-picker-note">No plugins installed.</p>
            )}
            {noPlugins && onOpenPlugins !== undefined && (
              <button
                type="button"
                className="panel-picker-plugins"
                aria-disabled={busy}
                onKeyDown={onButtonKeyDown}
                onClick={(event) => {
                  if (busy || heldKeyClick(event)) return;
                  onOpenPlugins();
                }}
              >
                Open Plugins
              </button>
            )}
            {waiting !== null && <p className="panel-picker-note">{waiting}</p>}
            {placing !== null && <p className="panel-picker-note">Placing…</p>}
            {failure !== null && (
              <p className="panel-params-error" role="alert">
                {failure}
              </p>
            )}
            {groups.map((group) => (
              <div
                key={group.id}
                className="panel-picker-group"
                role="group"
                aria-labelledby={`${titleId}-${group.id}`}
                data-plugin={group.id}
              >
                <h3 id={`${titleId}-${group.id}`}>{group.name}</h3>
                {group.description !== null && <p className="panel-picker-description">{group.description}</p>}
                {group.reason !== null && (
                  <p id={`${titleId}-${group.id}-reason`} className="panel-picker-reason">
                    {group.reason}
                  </p>
                )}
                {group.types.some(drawsOwnPage) && (
                  <p id={`${titleId}-${group.id}-page`} className="panel-picker-description">{PAGE_LINE}</p>
                )}
                {group.types.map((type) => {
                  const description = builtInDescription(type.reference);
                  const blocked = waiting !== null && listing !== null && neededParams(type, listing.settings).length === 0;
                  const disabled = !group.enabled || loading || busy || blocked;
                  const describedBy = [
                    ...(group.reason === null ? [] : [`${titleId}-${group.id}-reason`]),
                    ...(drawsOwnPage(type) ? [`${titleId}-${group.id}-page`] : []),
                  ].join(' ');
                  return (
                    <button
                      key={type.reference}
                      type="button"
                      className="panel-picker-option"
                      data-picker-option={type.reference}
                      aria-disabled={disabled}
                      aria-describedby={describedBy === '' ? undefined : describedBy}
                      onKeyDown={onButtonKeyDown}
                      onClick={(event) => {
                        if (disabled || heldKeyClick(event)) return;
                        void pick(type);
                      }}
                    >
                      <span className="panel-picker-title">{type.title}</span>{' '}
                      {description !== null && (
                        <>
                          <span className="panel-picker-description">{description}</span>{' '}
                        </>
                      )}
                      <span className="panel-picker-produces">{type.produces}</span>
                    </button>
                  );
                })}
              </div>
            ))}
          </>
        )}
        {step.kind === 'list' && <div className="confirm-actions">{cancelButton}</div>}
      </div>
    </div>
  );
}
