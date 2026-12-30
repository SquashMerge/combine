import { type MouseEvent, useEffect, useRef, useState } from 'react';
import { Menu, MenuItem, MenuSeparator } from '../controls/Menu';
import { dropClick } from '../controls/dropClick';
import { type SpaceKey, sameSpace, spaceKeyId } from '../model/space';
import { isOnlyCut, nameFault } from '../model/rowNames';
import type { TerminalSummary } from '../model/hosts';
import type { TermId } from '../model/ids';
import type { ActionSession, TerminalActionKind } from '../model/terminalActions';
import type { CloseOpener } from './closeQuestion';
import { type RenameEnd, RenameField } from './RenameField';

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

/** A row of the rail: a terminal's, or with null the space's own. */
export interface RailRow {
  space: SpaceKey;
  terminal: TermId | null;
}

export const sameRow = (a: RailRow | null, space: SpaceKey, terminal: TermId | null): boolean =>
  a !== null && a.terminal === terminal && sameSpace(a.space, space);

/** What the app does for the menus of the rail's rows. */
export interface RailActions {
  /** The menu of a space's row opens: only then is its host asked anything. */
  onSpaceMenu: (space: SpaceKey) => void;
  /** The entry that ends the space, or null when this app can't. */
  closing: (space: SpaceKey) => { label: string; reason: string | null } | null;
  /** `opener` gets the focus back; `key` says that a key picked it, which may still be held. */
  onCloseSpace: (space: SpaceKey, opener: HTMLElement | null, key: boolean) => void;
  onAddTerminal?: ((space: SpaceKey) => void) | undefined;
  /** Whether this app can rename a space, and why this one can't be now. `anew` leaves out what the host
      said before. */
  renamingSpace: (space: SpaceKey, anew?: boolean) => { reason: string | null } | null;
  /** `anew` asks the host again what the row of a space stands for. */
  onRename?: ((row: RailRow, session: ActionSession | null, anew?: boolean) => void) | undefined;
  /** The row whose name is being edited; `given` is the name a space was given when not all of it was told,
      undefined as long as the host has not said which space it is. */
  renamed: (RailRow & { given: string | null | undefined }) | null;
  /** `text` is null when nothing is to be sent, and undefined when `given` is, if there is one. */
  onRenamed: (row: RailRow, text: string | null | undefined, how: RenameEnd) => void;
  /** Why the row's last rename came to nothing, or did only a part. */
  renameFault: (row: RailRow) => string | null;
  onRenameFault: (row: RailRow, message: string | null) => void;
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
    // A name being edited has the menu and the keys of a text field.
    const inField = (event: Event): boolean => event.target instanceof HTMLInputElement;
    const onContextMenu = (event: globalThis.MouseEvent): void => {
      if (inField(event)) return;
      event.preventDefault();
      // A key asks for it as well, and then there is no pointer to be at.
      const pointed = event.button === 2 || event.ctrlKey;
      if (event.button === 0 && event.ctrlKey) dropClick();
      latest.current(pointed ? 'list' : 'item', pointed ? { x: event.clientX, y: event.clientY } : null);
    };
    const onKeyDown = (event: KeyboardEvent): void => {
      if (inField(event)) return;
      if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) latest.current('item', null);
    };
    // The press of a right click leaves the focus where it is, as in a terminal.
    const onMouseDown = (event: globalThis.MouseEvent): void => {
      if (inField(event)) return;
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

const FIELD = {
  space: { label: 'Space name', title: 'Enter keeps the name and Escape cancels.' },
  terminal: { label: 'Terminal name', title: 'Enter keeps the name and Escape cancels. An empty name goes back to the one it had without yours.' },
} as const;

export const railRowId = ({ space, terminal }: RailRow): string => JSON.stringify([spaceKeyId(space), terminal]);
const faultId = ({ space, terminal }: RailRow): string => `rename-fault:${spaceKeyId(space)}:${terminal ?? ''}`;

/** The name of a row while it is edited, in its place. */
export function RailNameField({ row, name, actions }: { row: RailRow; name: string; actions: RailActions }) {
  const of = row.terminal === null ? 'space' : 'terminal';
  // As the field opened: the list may name the row anew while it is edited.
  const [listed] = useState(name);
  const given = actions.renamed?.given;
  return (
    <RenameField
      className="rail-name"
      name={listed}
      again={given ?? null}
      againUnknown={given === undefined}
      {...FIELD[of]}
      fault={(text) => (text === given ? null : nameFault(text, of, listed))}
      onFault={(message) => actions.onRenameFault(row, message)}
      describedBy={actions.renameFault(row) !== null ? faultId(row) : undefined}
      onDone={(text, how) => actions.onRenamed(row, typeof text === 'string' && text !== given && isOnlyCut(text, listed) ? null : text, how)}
    />
  );
}

/** What became of the row's rename, under the row, until it is dismissed or another begins. */
export function RailNameFault({ row, actions }: { row: RailRow; actions: RailActions | undefined }) {
  const fault = actions?.renameFault(row) ?? null;
  if (actions === undefined || fault === null) return null;
  return (
    <p className="rail-name-fault" role="alert" id={faultId(row)}>
      <span>{fault}</span>
      {!sameRow(actions.renamed, row.space, row.terminal) && (
        <button type="button" className="popup-close" aria-label="Dismiss" title="Dismiss" onClick={() => actions.onRenameFault(row, null)}>
          <span aria-hidden="true">×</span>
        </button>
      )}
    </p>
  );
}
