import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent, MutableRefObject } from 'react';
import type { AgentTest } from '../model/agentTests';
import type { HostsSnapshot } from '../model/hosts';
import type { HostId } from '../model/ids';
import type { SpaceKey } from '../model/space';
import { MarkedTextView } from '../panels/MarkedTextView';
import { fuzzyFilter } from './fuzzy';
import {
  type PaletteAction,
  type PaletteHandlers,
  type PalettePanels,
  buildPaletteEntries,
  runPaletteAction,
} from './paletteEntries';
import { useGlobalShortcut } from './useGlobalShortcut';

interface CommandPaletteProps extends PaletteHandlers {
  snapshot: HostsSnapshot;
  /** Runs before each chosen entry does. */
  onChoose?: (action: PaletteAction) => void;
  panels?: PalettePanels | null;
  /** The space Add terminal can open for (selected, host connected), or null. */
  addTerminal?: SpaceKey | null;
  /** The space whose terminals can be ended or removed (selected, host connected), or null. */
  terminalActions?: SpaceKey | null;
  /** The space in view and what ends it (selected, host connected), or null. */
  closeSpace?: { space: SpaceKey; label: string; reason: string | null } | null;
  /** The space in view and why it can't be renamed, or null. */
  renameSpace?: { space: SpaceKey; reason: string | null } | null;
  /** The pages that agents test in this app. */
  tests?: readonly AgentTest[];
  /** The palette opens. */
  onShown?: () => void;
  /** Another modal dialog is open: Cmd+K doesn't open the palette over it. */
  blocked?: boolean;
  /** Told whether the palette is open, for what must not open over it. */
  shownRef?: MutableRefObject<boolean>;
  /** Each host's space order in the rail, so spaces are listed as the rail lists them. */
  spaceOrders?: ReadonlyMap<HostId, readonly string[]>;
}

const NO_TESTS: readonly AgentTest[] = [];
const NO_ORDERS: ReadonlyMap<HostId, readonly string[]> = new Map();

interface PaletteDialogProps extends Omit<CommandPaletteProps, 'blocked' | 'shownRef'> {
  onClose: () => void;
}

function PaletteDialog({
  snapshot,
  panels = null,
  addTerminal = null,
  terminalActions = null,
  closeSpace = null,
  renameSpace = null,
  tests = NO_TESTS,
  onShown,
  spaceOrders = NO_ORDERS,
  onClose,
  onChoose,
  ...handlers
}: PaletteDialogProps) {
  const [query, setQuery] = useState('');
  // The marked entry and its place. It stays marked where the list changes around it, until the user
  // types or moves on.
  const [mark, setMark] = useState<{ id: string | null; at: number }>({ id: null, at: 0 });
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  // The option a pointer press began on and its entry, kept until a click: an option that outlived
  // a change of its entry (keyed on the entry ID, it shouldn't) runs the action it was pressed for.
  const pressed = useRef<{ option: Element; action: PaletteAction } | null>(null);
  const entries = useMemo(
    () =>
      buildPaletteEntries(
        snapshot,
        panels,
        addTerminal,
        terminalActions,
        handlers.onOpenSettings !== undefined,
        spaceOrders,
        handlers.onOpenAbout !== undefined,
        handlers.onOpenSetup !== undefined,
        closeSpace,
        renameSpace,
        tests,
      ),
    [snapshot, panels, addTerminal, terminalActions, handlers.onOpenSettings, spaceOrders, handlers.onOpenAbout, handlers.onOpenSetup, closeSpace, renameSpace, tests],
  );
  const results = useMemo(() => fuzzyFilter(entries, query), [entries, query]);
  const marked = results.findIndex((entry) => entry.id === mark.id);
  const active = marked !== -1 ? marked : Math.min(mark.at, Math.max(results.length - 1, 0));
  const activeId = results[active]?.id ?? null;
  useEffect(() => {
    if (mark.id !== activeId || mark.at !== active) setMark({ id: activeId, at: active });
  }, [mark, activeId, active]);

  useEffect(() => {
    const previous = document.activeElement;
    input.current?.focus();
    onShown?.();
    return () => {
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);

  const optionId = (id: string) => `palette-option-${id}`;
  const activeEntry = results[active];

  function moveTo(at: number) {
    const entry = results[at];
    setMark({ id: entry?.id ?? null, at });
    if (entry !== undefined) document.getElementById(optionId(entry.id))?.scrollIntoView?.({ block: 'nearest' });
  }

  function onKeyDown(event: KeyboardEvent) {
    switch (event.key) {
      case 'Escape':
        event.preventDefault();
        onClose();
        return;
      case 'ArrowDown':
        event.preventDefault();
        moveTo(Math.min(active + 1, results.length - 1));
        return;
      case 'ArrowUp':
        event.preventDefault();
        moveTo(Math.max(active - 1, 0));
        return;
      case 'Tab':
        event.preventDefault();
        input.current?.focus();
        return;
      case 'Enter': {
        event.preventDefault();
        const entry = results[active];
        if (entry === undefined) return;
        onChoose?.(entry.action);
        runPaletteAction(entry.action, handlers, 'key');
        onClose();
        return;
      }
    }
  }

  return (
    <div
      className="palette-backdrop"
      onKeyDown={onKeyDown}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="palette" role="dialog" aria-modal="true" aria-label="Command palette">
        <input
          ref={input}
          type="text"
          role="combobox"
          aria-label="Search spaces, terminals and panels"
          aria-autocomplete="list"
          aria-expanded="true"
          aria-controls="palette-results"
          aria-activedescendant={activeEntry === undefined ? undefined : optionId(activeEntry.id)}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setMark({ id: null, at: 0 });
            if (list.current !== null) list.current.scrollTop = 0;
          }}
        />
        <ul ref={list} id="palette-results" role="listbox" aria-label="Results">
          {results.map((entry, position) => (
            <li
              key={entry.id}
              id={optionId(entry.id)}
              role="option"
              aria-selected={position === active}
              data-palette-entry={entry.action.kind}
              // Rows that scroll under a resting pointer get an event too, with no movement.
              onMouseMove={(event) => {
                if (event.movementX !== 0 || event.movementY !== 0) setMark({ id: entry.id, at: position });
              }}
              onPointerDown={(event) => {
                pressed.current = { option: event.currentTarget, action: entry.action };
              }}
              onClick={(event) => {
                const press = pressed.current;
                pressed.current = null;
                const action = press?.option === event.currentTarget ? press.action : entry.action;
                onChoose?.(action);
                runPaletteAction(action, handlers, 'pointer');
                onClose();
              }}
            >
              <span className="label">
                <MarkedTextView text={entry.labelMarked ?? entry.label} />
              </span>
              <span className="detail">
                <MarkedTextView text={entry.detailMarked ?? entry.detail} />
              </span>
            </li>
          ))}
        </ul>
        {results.length === 0 && <p className="palette-empty">No matches.</p>}
      </div>
    </div>
  );
}

export function CommandPalette({ blocked = false, shownRef, ...props }: CommandPaletteProps) {
  const [open, setOpen] = useState(false);
  if (shownRef !== undefined) shownRef.current = open;
  const blockedRef = useRef(blocked);
  blockedRef.current = blocked;
  const toggle = useCallback(() => setOpen((on) => (on ? false : !blockedRef.current)), []);
  const close = useCallback(() => setOpen(false), []);
  useGlobalShortcut('k', toggle);
  if (!open) return null;
  return <PaletteDialog {...props} onClose={close} />;
}
