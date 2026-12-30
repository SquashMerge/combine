import { useEffect, useRef, useState } from 'react';
import type { MouseEvent } from 'react';
import { Menu } from '../controls/Menu';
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

export function AddTerminalMenu({
  port,
  snapshot,
  selected,
  onSpawned,
  openRequest = 0,
}: AddTerminalMenuProps) {
  const [open, setOpen] = useState(false);
  // Opened with a key the menu starts on its first item, with the pointer on none.
  const [start, setStart] = useState<'item' | 'list' | 'away'>('item');
  const focusFirst = useRef(false);
  // The focus request had to wait for a starting pick.
  const focusWaited = useRef(false);
  const firstItem = useRef<HTMLElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const handledRequest = useRef(openRequest);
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

  // It is back with its host, by itself: the user may be typing elsewhere by then.
  useEffect(() => { if (!connected) setStart('away'); }, [connected]);

  function close() {
    // A pick already sent is the user's approval and can't be taken back: the menu stays open
    // until it is answered, so a refusal is shown and a success still opens the new terminal.
    if (!sources.stop()) return;
    focusFirst.current = false;
    setOpen(false);
  }

  function openMenu(from: 'item' | 'list') {
    if (selected === null) return;
    setStart(from);
    setOpen(true);
    sources.clearError();
    sources.load();
  }

  function toggle(event: MouseEvent) {
    if (open) {
      close();
      return;
    }
    openMenu(event.detail === 0 ? 'item' : 'list');
  }

  // The palette's Add terminal entry: open as the button would, never pick anything. A menu that
  // is already open keeps its listing and any pending pick; only the focus moves. While a pick is
  // starting its items are disabled and can't take focus, so the focus waits for the answer.
  useEffect(() => {
    if (openRequest === handledRequest.current) return;
    handledRequest.current = openRequest;
    if (disabled) return;
    if (!open) {
      openMenu('item');
      return;
    }
    focusFirst.current = true;
    focusWaited.current = false;
    focusFirstItem();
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
    if (starting !== null || item === null) {
      if (starting !== null) focusWaited.current = true;
      return;
    }
    focusFirst.current = false;
    const waited = focusWaited.current;
    focusWaited.current = false;
    if (waited) {
      const current = document.activeElement;
      const free =
        current === null || current === document.body || current.closest('.spawn-menu') !== null;
      if (!free) return;
    }
    item.focus();
  }

  useEffect(() => {
    focusFirstItem();
  }, [showMenu, starting]);

  const title =
    disabled && selected !== null && host !== undefined ? `${host.name} isn't connected` : undefined;

  return (
    <>
      <button
        ref={button}
        type="button"
        className="button-primary add-terminal"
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
      {selected !== null && (
        <Menu open={showMenu} onClose={close} button={button} label="Add terminal" start={start} side="right" className="spawn-menu">
          <SpawnSourceItems
            space={selected}
            sources={sources}
            variant="menu"
            disabled={starting !== null}
            firstItemRef={firstItem}
            onPick={(_, key, source) => sources.choose(key, source, (space, terminal) => {
              focusFirst.current = false;
              setOpen(false);
              onSpawned(space, terminal);
            })}
          />
        </Menu>
      )}
    </>
  );
}
