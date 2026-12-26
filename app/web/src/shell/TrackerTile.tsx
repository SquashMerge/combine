/**
 * The Tracker in a tile (#381): the rail's list with a filter over it, and every open group shown.
 * The filter and the folds are the window's, so they outlive the tile.
 */
import { memo, useId, useLayoutEffect, useMemo, useRef } from 'react';
import type { OpenUrlPort, TerminalActionPort } from '../ipc/port';
import type { HostView, TerminalSummary } from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, spaceKeyId } from '../model/space';
import { type GroupKey, type IdleSince, type PlaceInSpace, type QuestionRow, type TrackerFilter, emptyText, filterTracker } from '../model/tracker';
import { TrackerList } from './TrackerList';
import { release } from './trackerHold';
import { useTrackerView } from './useTrackerView';
import './tracker.css';

const OPEN_IN_TILE: ReadonlySet<GroupKey> = new Set<GroupKey>(['waiting_on_operator', 'todo', 'in_progress', 'blocked']);

const FILTERS: readonly { value: TrackerFilter; label: string }[] = [
  { value: 'all', label: 'All' },
  { value: 'space', label: 'This space' },
  { value: 'agent', label: 'The selected agent' },
];

/** What the user chose for the Tracker's tiles. */
export interface TrackerTileState {
  filter: TrackerFilter;
  folds: ReadonlyMap<GroupKey, boolean>;
}

export const TRACKER_TILE_STATE: TrackerTileState = { filter: 'all', folds: new Map() };

const PRESS = ['mousedown', 'mouseup', 'click', 'dblclick'] as const;
let watched: AbortController | null = null;

/**
 * After a press in `tile`, keeps the rest of a double click from what that press put in the tile's
 * place: a terminal, or another space's layout. On the window, since the tile may be gone by then.
 */
function stopSecondHalf(tile: HTMLElement, { detail }: MouseEvent): void {
  if (detail !== 1) return;
  watched?.abort();
  const own = new AbortController();
  watched = own;
  const each = (event: MouseEvent) => {
    if (event.detail <= 1) {
      if (event.type === 'mousedown') own.abort();
    } else if (!(event.target instanceof Node) || !tile.contains(event.target)) {
      event.preventDefault();
      event.stopImmediatePropagation();
    }
  };
  for (const type of PRESS) window.addEventListener(type, each, { capture: true, signal: own.signal });
}

interface TrackerTileProps {
  hosts: readonly HostView[];
  space: SpaceKey;
  /** The space's active terminal. */
  selected: TerminalSummary | null;
  port: Pick<TerminalActionPort, 'actOnItem'>;
  openUrlPort: OpenUrlPort;
  onShowTerminal: (space: SpaceKey, terminal: TermId) => void;
  onShowSpace: (space: SpaceKey) => void;
  onShowQuestion: (row: QuestionRow) => void;
  goneQuestion?: string | null | undefined;
  onShowLink: (to: PlaceInSpace) => Promise<string | null>;
  state: TrackerTileState;
  onState: (change: (state: TrackerTileState) => TrackerTileState) => void;
  idleSince?: IdleSince | undefined;
  now?: (() => number) | undefined;
}

export const TrackerTile = memo(function TrackerTile({
  hosts, space, selected, port, openUrlPort, onShowTerminal, onShowSpace, onShowQuestion, goneQuestion, onShowLink, state, onState, idleSince, now,
}: TrackerTileProps) {
  const id = useId();
  const { filter, folds } = state;
  const scroller = useRef<HTMLDivElement>(null);
  const all = useTrackerView(hosts, now, idleSince);
  const agent = selected?.id ?? null;
  const view = useMemo(() => filterTracker(all, filter, { space, agent }), [all, filter, space, agent]);

  // Another choice is another list: it starts at its top, with no room kept from the one before.
  const list = `${filter}${filter === 'all' ? '' : ` ${spaceKeyId(space)}`}${filter === 'agent' ? ` ${agent ?? ''}` : ''}`;
  useLayoutEffect(() => {
    if (scroller.current === null) return;
    release(scroller.current);
    scroller.current.scrollTop = 0;
  }, [list]);

  return (
    <div
      className="tracker-tile"
      onClickCapture={(event) => stopSecondHalf(event.currentTarget, event.nativeEvent)}
      onClick={(event) => {
        // What the line, a question or a link into a space shows takes the tile focus: this tile must not take it back.
        if (event.target instanceof Element && event.target.closest('button.tracker-line, button.tracker-question, button[data-leads="in"]') !== null) event.stopPropagation();
      }}
    >
      <div className="tracker-filter">
        <label htmlFor={id}>Show</label>
        <select
          id={id}
          value={filter}
          onChange={(event) => {
            const next = event.target.value as TrackerFilter;
            onState((current) => ({ ...current, filter: next }));
          }}
        >
          {FILTERS.map(({ value, label }) => <option key={value} value={value}>{label}</option>)}
        </select>
      </div>
      {/* It takes the focus of a row that goes: a key meant for that row must not choose another filter. */}
      <div ref={scroller} className="tracker-body" role="group" aria-label="Tracker" tabIndex={-1}>
        {view.unsent.map(({ hostId, text }) => <p key={hostId} className="tracker-unsent">{text}</p>)}
        {view.groups.length === 0 && view.unsent.length === 0 && <p className="view-panel-status" role="status">{emptyText(filter, selected)}</p>}
        <TrackerList
          view={view}
          all={all}
          port={port}
          openUrlPort={openUrlPort}
          onShowTerminal={onShowTerminal}
          onShowSpace={onShowSpace}
          onShowQuestion={onShowQuestion}
          goneQuestion={goneQuestion}
          onShowLink={onShowLink}
          openAtFirst={OPEN_IN_TILE}
          folds={folds}
          onFold={(status, open) => onState((current) => ({ ...current, folds: new Map(current.folds).set(status, open) }))}
          scroller={scroller}
          header={scroller}
          now={now}
        />
      </div>
    </div>
  );
});
