import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent } from 'react';
import type { SpawnPort } from '../ipc/port';
import { type HostsSnapshot, isConnected } from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, spaceKeyId } from '../model/space';
import { SpawnSourceItems } from './SpawnSourceItems';
import { useSpawnSources } from './useSpawnSources';
import './addTerminal.css';

interface AddTerminalMenuProps {
  port: SpawnPort;
  snapshot: HostsSnapshot;
  selected: SpaceKey | null;
  onSpawned: (space: SpaceKey, terminal: TermId) => void;
  /** Each increase opens the menu, as a click on its button does, and focuses its first item. */
  openRequest?: number;
}

/** The keys that activate a focused button. */
function isActivationKey(key: string): boolean {
  return key === 'Enter' || key === ' ';
}

export function AddTerminalMenu({
  port,
  snapshot,
  selected,
  onSpawned,
  openRequest = 0,
}: AddTerminalMenuProps) {
  const [open, setOpen] = useState(false);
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
  const selectedId = selected === null ? null : spaceKeyId(selected);

  const host =
    selected === null ? undefined : snapshot.hosts.find((h) => h.hostId === selected.hostId);
  const connected = host !== undefined && isConnected(host);
  const disabled = selected === null || !connected;
  const showMenu = open && !disabled;
  const sources = useSpawnSources(port, selected, connected, open);
  const { starting } = sources;

  useEffect(() => {
    focusFirst.current = false;
    setOpen(false);
  }, [selectedId]);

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

  function close() {
    // A pick already sent is the user's approval and can't be taken back: the menu stays open
    // until it is answered, so a refusal is shown and a success still opens the new terminal.
    if (!sources.stop()) return;
    focusFirst.current = false;
    setOpen(false);
  }

  function openMenu() {
    if (selected === null) return;
    setOpen(true);
    sources.clearError();
    sources.load();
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

  const title =
    disabled && selected !== null && host !== undefined ? `${host.name} isn't connected` : undefined;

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
          <SpawnSourceItems
            space={selected}
            sources={sources}
            variant="menu"
            disabled={starting !== null}
            firstItemRef={firstItem}
            onItemKeyDown={onItemKeyDown}
            onPick={(event, key, source) => {
              if (heldKeyClick(event)) return;
              sources.choose(key, source, (space, terminal) => {
                focusFirst.current = false;
                setOpen(false);
                onSpawned(space, terminal);
              });
            }}
          />
        </div>
      )}
    </div>
  );
}
