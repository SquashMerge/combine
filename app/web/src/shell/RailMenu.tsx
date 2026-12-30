import { type MouseEvent, useEffect, useRef, useState } from 'react';
import { Menu, MenuItem, MenuSeparator } from '../controls/Menu';
import { dropClick } from '../controls/dropClick';
import type { SpaceKey } from '../model/space';
import type { TerminalSummary } from '../model/hosts';
import type { TermId } from '../model/ids';
import type { ActionSession, TerminalActionKind } from '../model/terminalActions';
import type { CloseOpener } from './closeQuestion';

/** One thing a row of the rail can do. What does not apply to the row is left out by the row. */
export interface RailEntry {
  id: string;
  label: string;
  /** Why it can't be done now: the entry is dimmed and says so. */
  reason?: string | null | undefined;
  /** What it does can't be undone: last, and set apart. */
  apart?: boolean;
  onPick: (event: MouseEvent<HTMLElement>) => void;
}

/** What the app does for the menus of the rail's rows. */
export interface RailActions {
  /** The menu of a space's row opens: only then is its host asked anything. */
  onSpaceMenu: (space: SpaceKey) => void;
  /** The entry that ends the space, or null when this app can't. */
  closing: (space: SpaceKey) => { label: string; reason: string | null } | null;
  /** `opener` gets the focus back; `key` says that a key picked it, which may still be held. */
  onCloseSpace: (space: SpaceKey, opener: HTMLElement | null, key: boolean) => void;
  onAddTerminal?: ((space: SpaceKey) => void) | undefined;
  /** Why a terminal of the space in view can't be shown in the focused tile, or null. */
  tileRefusal: (terminal: TermId) => string | null;
  onShowInFocusedTile: (space: SpaceKey, terminal: TermId) => void;
  onTakeInput: (space: SpaceKey, terminal: TermId) => void;
  onStopEvents: (space: SpaceKey, terminal: TermId, origin: ActionSession) => void;
  /** What the button of a row in the space in view does, for a terminal of any space. */
  onEnd?: ((space: SpaceKey, terminal: TerminalSummary, action: TerminalActionKind, opener: CloseOpener, origin: ActionSession) => void)
    | undefined;
  onCopy: (text: string, what: string) => void;
}

/**
 * The menu of a row in the rail: by a right click, by the Menu key or Shift+F10 on what is in the row,
 * and by the `⋯` that shows while the row is hovered or has the focus. Its button's parent is the row.
 */
export function RailMenu({ label, session = null, entries, onOpen }: {
  label: string;
  /** The session of the list the row is from. */
  session?: ActionSession | null;
  /** `opened` is the session the menu was opened in: what it says and does stays about that one. */
  entries: (opened: ActionSession | null) => readonly RailEntry[];
  onOpen?: () => void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  // Kept while it closes: the entry that has the focus has to be there to give it back.
  const [asked, setAsked] = useState<{ start: 'item' | 'list'; at: { x: number; y: number } | null; session: ActionSession | null } | null>(null);
  const show = (start: 'item' | 'list', at: { x: number; y: number } | null): void => {
    setAsked({ start, at, session });
    setOpen(true);
    onOpen?.();
  };
  const latest = useRef(show);
  latest.current = show;

  useEffect(() => {
    const row = button.current?.parentElement;
    if (row == null) return;
    const onContextMenu = (event: globalThis.MouseEvent): void => {
      event.preventDefault();
      // A key asks for it as well, and then there is no pointer to be at.
      const pointed = event.button === 2 || event.ctrlKey;
      if (event.button === 0 && event.ctrlKey) dropClick();
      latest.current(pointed ? 'list' : 'item', pointed ? { x: event.clientX, y: event.clientY } : null);
    };
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) latest.current('item', null);
    };
    // The press of a right click leaves the focus where it is, as in a terminal.
    const onMouseDown = (event: globalThis.MouseEvent): void => {
      if (event.button === 2 || (event.button === 0 && event.ctrlKey)) event.preventDefault();
    };
    row.addEventListener('contextmenu', onContextMenu);
    row.addEventListener('keydown', onKeyDown);
    row.addEventListener('mousedown', onMouseDown);
    return () => {
      row.removeEventListener('contextmenu', onContextMenu);
      row.removeEventListener('keydown', onKeyDown);
      row.removeEventListener('mousedown', onMouseDown);
    };
  }, []);

  return (
    <>
      <button
        ref={button}
        type="button"
        className="rail-more"
        aria-label={`Actions: ${label}`}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={(event) => {
          if (open) setOpen(false);
          else show(event.detail === 0 ? 'item' : 'list', null);
        }}
      >
        <span aria-hidden="true">⋯</span>
      </button>
      <Menu open={open} onClose={() => setOpen(false)} button={button} label={label} start={asked?.start ?? 'item'} at={asked?.at ?? null}>
        {asked !== null && entries(asked.session).flatMap((entry) => [
          ...(entry.apart === true ? [<MenuSeparator key={`${entry.id}:apart`} />] : []),
          <MenuItem key={entry.id} disabled={entry.reason != null} danger={entry.apart === true} onPick={(event) => {
            setOpen(false);
            entry.onPick(event);
          }}>
            {entry.label}
            {entry.reason != null && <span className="popup-reason">{entry.reason}</span>}
          </MenuItem>,
        ])}
      </Menu>
    </>
  );
}
