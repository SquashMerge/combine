import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent } from 'react';
import type { SpawnPort } from '../ipc/port';
import { type HostsSnapshot, isConnected } from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, folderName, spaceKeyId } from '../model/space';
import {
  SpawnError,
  type SpawnSource,
  TEMPLATE_CHANGED,
  type TemplateList,
  formatCommandLine,
  quoteWord,
} from '../model/spawn';
import './addTerminal.css';

interface AddTerminalMenuProps {
  port: SpawnPort;
  snapshot: HostsSnapshot;
  selected: SpaceKey | null;
  onSpawned: (space: SpaceKey, terminal: TermId) => void;
  /** Each increase opens the menu, as a click on its button does, and focuses its first item. */
  openRequest?: number;
}

type Listing =
  | { kind: 'loading' }
  | { kind: 'loaded'; list: TemplateList }
  | { kind: 'failed'; message: string };

const SHELL_KEY = 'shell';

/** The keys that activate a focused button. */
function isActivationKey(key: string): boolean {
  return key === 'Enter' || key === ' ';
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function AddTerminalMenu({
  port,
  snapshot,
  selected,
  onSpawned,
  openRequest = 0,
}: AddTerminalMenuProps) {
  const [open, setOpen] = useState(false);
  const [listing, setListing] = useState<Listing>({ kind: 'loading' });
  const [starting, setStarting] = useState<string | null>(null);
  const [spawnError, setSpawnError] = useState<string | null>(null);
  const generation = useRef(0);
  const busy = useRef(false);
  const focusFirst = useRef(false);
  // The focus request had to wait for a starting pick.
  const focusWaited = useRef(false);
  const firstItem = useRef<HTMLButtonElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const handledRequest = useRef(openRequest);
  // True from a palette request until a fresh key press: the key that ran the palette entry
  // may still be down, and its auto-repeat must not activate the item it focused.
  const heldKey = useRef(false);
  const [holding, setHolding] = useState(false);
  // The host reconnected while a pick was running: the list is stale, but listing again then would
  // drop the pick's answer, so the refresh waits for that answer.
  const refreshOwed = useRef(false);
  const selectedId = selected === null ? null : spaceKeyId(selected);

  const host =
    selected === null ? undefined : snapshot.hosts.find((h) => h.hostId === selected.hostId);
  const connected = host !== undefined && isConnected(host);
  const disabled = selected === null || !connected;
  const showMenu = open && !disabled;

  useEffect(() => {
    generation.current += 1;
    busy.current = false;
    refreshOwed.current = false;
    focusFirst.current = false;
    setOpen(false);
    setStarting(null);
    setSpawnError(null);
    setListing({ kind: 'loading' });
  }, [selectedId]);

  // The menu sits on the selected space's row, so a change of space unmounts it rather than
  // changing `selected`. Its pending listing and pick are dropped then too: a late reply must not
  // reach `onSpawned` and replace the activation a newer pick asked for.
  useEffect(
    () => () => {
      generation.current += 1;
      busy.current = false;
    },
    [],
  );

  useEffect(() => {
    if (!showMenu) return;
    function onKeyDown(event: globalThis.KeyboardEvent) {
      // A dialog above the menu (the palette) that handled this Escape keeps it.
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      event.preventDefault();
      close();
    }
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [showMenu]);

  // The host connected again while the menu was open: its old list may be stale, so list again,
  // now or, while a pick runs, once it is answered.
  const wasConnected = useRef(connected);
  const connectedNow = useRef(connected);
  connectedNow.current = connected;
  useEffect(() => {
    const reconnected = connected && !wasConnected.current;
    wasConnected.current = connected;
    if (!reconnected || !open || selected === null) return;
    if (busy.current) refreshOwed.current = true;
    else loadTemplates(selected);
    // Only a change of connection lists again; `open` and `selected` are read as they are now.
  }, [connected]);

  function close() {
    // A pick already sent is the user's approval and can't be taken back: the menu stays open
    // until it is answered, so a refusal is shown and a success still opens the new terminal.
    if (busy.current) return;
    generation.current += 1;
    busy.current = false;
    refreshOwed.current = false;
    focusFirst.current = false;
    setOpen(false);
    setStarting(null);
  }

  function loadTemplates(space: SpaceKey) {
    refreshOwed.current = false;
    generation.current += 1;
    const mine = generation.current;
    setListing({ kind: 'loading' });
    port.listTemplates(space.hostId, space.path).then(
      (list) => {
        if (generation.current === mine) setListing({ kind: 'loaded', list });
      },
      (error: unknown) => {
        if (generation.current === mine) setListing({ kind: 'failed', message: messageOf(error) });
      },
    );
  }

  function openMenu() {
    if (selected === null) return;
    setOpen(true);
    setSpawnError(null);
    loadTemplates(selected);
  }

  function toggle() {
    if (open) {
      close();
      return;
    }
    openMenu();
  }

  // The palette's Add terminal entry: open as the button would, never pick anything. A menu that
  // is already open keeps its listing and any pending pick; only the focus moves. While a pick is
  // starting its items are disabled and can't take focus, so the focus waits for the answer.
  useEffect(() => {
    if (openRequest === handledRequest.current) return;
    handledRequest.current = openRequest;
    if (disabled) return;
    heldKey.current = true;
    setHolding(true);
    focusFirst.current = true;
    focusWaited.current = false;
    if (open) {
      focusFirstItem();
      return;
    }
    openMenu();
  }, [openRequest]);

  /**
   * Hands a focus request to the first item once it can take it. A request the menu could serve at
   * once takes the focus wherever it is (the palette has just put it back where it was). One that
   * had to wait for a pick yields to whatever took the focus meanwhile: a palette opened again, a
   * close question, any other control. It then takes the focus only from nowhere (the body) or
   * from inside this menu.
   */
  function focusFirstItem() {
    if (!focusFirst.current || !showMenu) return;
    const item = firstItem.current;
    if (starting !== null || item === null || item.disabled) {
      if (starting !== null) focusWaited.current = true;
      return;
    }
    focusFirst.current = false;
    const waited = focusWaited.current;
    focusWaited.current = false;
    if (waited) {
      const current = document.activeElement;
      const free =
        current === null || current === document.body || root.current?.contains(current) === true;
      if (!free) return;
    }
    item.focus();
  }

  useEffect(() => {
    focusFirstItem();
  }, [showMenu, starting]);

  // The palette runs its entry on Enter, so Enter is the key that may still be held. Its release,
  // or a fresh press of an activation key (Enter or Space, not an auto-repeat), ends the hold;
  // other keys, such as a modifier let go, don't. Capture runs before a focused button turns the
  // keydown into a click. Listening only while a palette request's key may still be held.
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
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('keyup', onKeyUp, true);
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('keyup', onKeyUp, true);
    };
  }, [holding]);

  /** A click the keyboard made (`detail` 0) while the palette's key is still held is not a pick. */
  function heldKeyClick(event: MouseEvent<HTMLButtonElement>): boolean {
    return heldKey.current && event.detail === 0;
  }

  /** An auto-repeated activation key never picks an item: a pick takes its own press. */
  function onItemKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.repeat && isActivationKey(event.key)) event.preventDefault();
  }

  function choose(key: string, source: SpawnSource) {
    if (selected === null || busy.current) return;
    busy.current = true;
    const mine = generation.current;
    setStarting(key);
    setSpawnError(null);
    port.spawnTerminal(selected.hostId, selected.path, source).then(
      (terminal) => {
        if (generation.current !== mine) return;
        busy.current = false;
        refreshOwed.current = false;
        focusFirst.current = false;
        setStarting(null);
        setOpen(false);
        onSpawned(selected, terminal);
      },
      (error: unknown) => {
        if (generation.current !== mine) return;
        busy.current = false;
        setStarting(null);
        if (error instanceof SpawnError && error.code === TEMPLATE_CHANGED) {
          // The listed definition is stale: show the new one and wait for another click.
          setSpawnError(error.message);
          loadTemplates(selected);
          return;
        }
        setSpawnError(`Couldn't add the terminal: ${messageOf(error)}`);
        // A reconnect during the pick owes the menu a new list; the refusal stays shown above it.
        // Still disconnected, the reconnect itself lists again.
        if (refreshOwed.current && connectedNow.current) loadTemplates(selected);
      },
    );
  }

  const title =
    disabled && selected !== null && host !== undefined ? `${host.name} isn't connected` : undefined;
  const list = listing.kind === 'loaded' ? listing.list : null;
  const itemLabel = (key: string, label: string) => (starting === key ? 'Starting…' : label);

  return (
    <div className="add-terminal" ref={root}>
      <button
        type="button"
        className="button-primary add-terminal__trigger"
        aria-label="Add terminal"
        aria-haspopup="menu"
        aria-expanded={showMenu}
        disabled={disabled}
        title={title ?? 'Add terminal'}
        onClick={toggle}
      >
        <svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12">
          <path d="M6 1.5v9M1.5 6h9" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
        </svg>
      </button>
      {showMenu && selected !== null && (
        <div role="menu" aria-label="Add terminal">
          <button
            ref={firstItem}
            type="button"
            role="menuitem"
            disabled={starting !== null}
            onKeyDown={onItemKeyDown}
            onClick={(event) => {
              if (heldKeyClick(event)) return;
              choose(SHELL_KEY, { kind: 'shell' });
            }}
          >
            <span className="label">{itemLabel(SHELL_KEY, 'Shell')}</span>
            <span className="detail"> Shell in <code>{folderName(selected.path)}</code></span>
          </button>
          {listing.kind === 'loading' && <p role="status">Loading templates…</p>}
          {list?.templates.map((template) => {
            const key = `template:${template.panel}`;
            return (
              <button
                key={key}
                type="button"
                role="menuitem"
                disabled={starting !== null}
                onKeyDown={onItemKeyDown}
                onClick={(event) => {
                  if (heldKeyClick(event)) return;
                  choose(key, { kind: 'template', panel: template.panel, hash: template.hash });
                }}
              >
                <span className="label">{itemLabel(key, template.title ?? template.slot)}</span>
                <code className="command">{formatCommandLine(template)}</code>
                {template.cwd !== '' && (
                  <span className="detail">
                    in <code>{quoteWord(template.cwd)}</code>
                  </span>
                )}
              </button>
            );
          })}
          {list?.skipped.map((skipped) => (
            <div
              key={`skipped:${skipped.panel}`}
              role="menuitem"
              aria-disabled="true"
              data-dimmed="true"
            >
              <code>{skipped.panel}</code>: {skipped.reason}
            </div>
          ))}
          {list?.error != null && <p role="alert">{list.error}</p>}
          {listing.kind === 'failed' && (
            <p role="alert">Couldn't list templates: {listing.message}</p>
          )}
          {spawnError !== null && <p role="alert">{spawnError}</p>}
        </div>
      )}
    </div>
  );
}
