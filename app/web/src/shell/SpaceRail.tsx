import {
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useId,
  useEffect, useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  type AttentionPart,
  NO_SEEN,
  type Seen,
  attentionParts,
  hostAttention,
  spaceAttention,
} from '../model/agent';
import {
  type HostView,
  type HostsSnapshot,
  type SpaceView,
  type TerminalSummary,
  isConnected,
  isLive,
} from '../model/hosts';
import type { HostId, TermId } from '../model/ids';
import { type AgentTest, testsIn } from '../model/agentTests';
import { type SpaceKey, sameSpace, spaceKeyId } from '../model/space';
import { herdrIdsOf } from '../model/spaceManagement';
import { type ActionSession, type TerminalActionKind, actionSessionOf } from '../model/terminalActions';
import type { HostsPort } from '../ipc/port';
import { BeforeUpdate } from '../panels/BeforeUpdate';
import { StateGlyph, type GlyphShape } from '../panels/StateGlyph';
import { connectionShape, describeHost } from './connectionText';
import type { CloseOpener } from './closeQuestion';
import { moveSpace, sortSpaces } from './order';
import { useSpaceDrag } from './useSpaceDrag';
import { type RailActions, type RailEntry, RailMenu, RailNameFault, RailNameField, sameRow } from './RailMenu';
import { type ActiveTerminals, TerminalList, type Testing, isWatched } from './TerminalList';
import { TestMark } from './TestMark';
import { noRepeat } from './trackerParts';
import { type NameClicks, type NamedRow, useNameClicks } from './useNameClicks';
import logoUrl from './combine-icon-small.svg';

interface SpaceRailProps {
  snapshot: HostsSnapshot;
  selected: SpaceKey | null;
  port: HostsPort;
  readOnlySpaces?: ReadonlySet<string>;
  /** Opens Set up this Mac, where the app can do that: without hosts, and for an update of this Mac. */
  onSetUp?: (() => void) | undefined;
  /** Without hosts: opens the guide, where the app can't. */
  onGuide?: (() => void) | undefined;
  /** Opens the place that has the newer app, for a host whose Combine is newer. */
  onNewerApp?: (() => void) | undefined;
  onSelect: (key: SpaceKey) => void;
  /** Each space's active terminal, keyed by space ID. */
  active?: ActiveTerminals;
  onSelectTerminal?: (space: SpaceKey, id: TermId) => void;
  /** "All spaces": every space's terminals are shown. */
  allSpaces?: boolean;
  onToggleAllSpaces?: () => void;
  /** The Add terminal control, shown on the selected space's row. */
  addTerminal?: ReactNode;
  /** The `done` turns this client has viewed. */
  seen?: Seen;
  /** The in-app notices, shown under the header. */
  notices?: ReactNode;
  /**
   * The Tracker, kept in sight with Settings under the hosts, which then scroll by themselves.
   * Given always or never: the rail's rows are drawn anew when that changes.
   */
  tracker?: ReactNode;
  /** The pages that agents test in this app. */
  testing?: Testing | undefined;
  /** How much waits for the user in each space, by its ID: the Tracker's own count (`TrackerView.waitingIn`). */
  waitingIn?: ReadonlyMap<string, number> | undefined;
  /** Shows what waits in a space; `opener` is the button pressed. */
  onShowWaiting?: (space: SpaceKey, opener: HTMLElement) => void;
  /** Ends or removes a terminal; only the selected space's rows offer it. */
  onTerminalAction?: (
    space: SpaceKey,
    terminal: TerminalSummary,
    action: TerminalActionKind,
    opener: CloseOpener,
    origin: ActionSession,
  ) => void;
  /** The terminals with an action in flight, by `terminalKey`. */
  busyTerminals?: ReadonlySet<string>;
  /** Opens Settings; the rail shows its button last. */
  onOpenSettings?: () => void;
  /** Each host's choices from its client state: the user's space order and whether it is collapsed. */
  rails?: ReadonlyMap<HostId, HostRail>;
  /**
   * Moves a host's spaces into a new order: the IDs of every space the rail lists for it, in their
   * new order. Without it the rows can't be moved.
   */
  onMoveSpaces?: (hostId: HostId, order: string[]) => void;
  /** Collapses or expands a host's section. Without it the hosts have no disclosure. */
  onToggleHost?: (hostId: HostId, collapsed: boolean) => void;
  /** What the menus of the rows do. Without it they have none. */
  actions?: RailActions | undefined;
}

/** A host's rail choices, kept in its client state file. */
export interface HostRail {
  spaceOrder: readonly string[];
  collapsed: boolean;
}

const NO_RAIL: HostRail = { spaceOrder: [], collapsed: false };

const ATTENTION_SHAPES: Record<'blocked' | 'error' | 'done', GlyphShape> = {
  blocked: 'bang',
  error: 'cross',
  done: 'check',
};

/** The viewer's own disclosure choices: spaces opened, and spaces closed that would be open. */
interface Disclosure {
  opened: ReadonlySet<string>;
  closed: ReadonlySet<string>;
}

interface HostSectionProps {
  host: HostView;
  selected: SpaceKey | null;
  port: HostsPort;
  readOnlySpaces: ReadonlySet<string>;
  onSelect: (key: SpaceKey) => void;
  active: ActiveTerminals;
  onSelectTerminal: ((space: SpaceKey, id: TermId) => void) | undefined;
  allSpaces: boolean;
  disclosure: Disclosure;
  onToggleSpace: (id: string, expanded: boolean) => void;
  addTerminal: ReactNode;
  seen: Seen;
  onTerminalAction: SpaceRailProps['onTerminalAction'];
  busyTerminals: ReadonlySet<string> | undefined;
  rail: HostRail;
  onMoveSpaces: SpaceRailProps['onMoveSpaces'];
  onToggleHost: SpaceRailProps['onToggleHost'];
  testing: Testing | undefined;
  waitingIn: SpaceRailProps['waitingIn'];
  onShowWaiting: SpaceRailProps['onShowWaiting'];
  actions: RailActions | undefined;
  names: NameClicks;
  /** Opens the window that can update this Mac. */
  onUpdate: (() => void) | undefined;
  onNewerApp: (() => void) | undefined;
}

interface FocusedNumber {
  number: Element;
  row: Element | null;
}

function AttentionParts({ parts }: { parts: readonly AttentionPart[] }) {
  return parts.map((part) => (
    <span key={part.state} data-state={part.state}>
      <StateGlyph shape={ATTENTION_SHAPES[part.state]} />
      {part.text}
    </span>
  ));
}

/** Alt+Up or Alt+Down, and no other modifier: the keys that move a focused space row. */
function moveStep(event: KeyboardEvent<HTMLElement>): -1 | 1 | 0 {
  if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return 0;
  if (event.key === 'ArrowUp') return -1;
  if (event.key === 'ArrowDown') return 1;
  return 0;
}

function HostSection({
  host,
  selected,
  port,
  readOnlySpaces,
  onSelect,
  active,
  onSelectTerminal,
  allSpaces,
  disclosure,
  onToggleSpace,
  addTerminal,
  seen,
  onTerminalAction,
  busyTerminals,
  rail,
  onMoveSpaces,
  onToggleHost,
  testing,
  waitingIn,
  onShowWaiting,
  actions,
  names,
  onUpdate,
  onNewerApp,
}: HostSectionProps) {
  const { connection, hostId } = host;
  const [retryError, setRetryError] = useState<string | null>(null);
  const listId = useId();
  const section = useRef<HTMLElement>(null);
  const list = useRef<HTMLUListElement>(null);
  // The row control a key moved: kept in view once the move is drawn.
  const moved = useRef<HTMLElement | null>(null);
  const connected = isConnected(host);
  const live = isLive(host);
  const dimmed = connected ? 'false' : 'true';
  // A host with no host ID has no client state file, so nothing to collapse or order it by.
  const collapsible = hostId !== null && onToggleHost !== undefined;
  const collapsed = collapsible && rail.collapsed;
  const spaces = sortSpaces(host.spaces, rail.spaceOrder);
  const ids = spaces.map((space) => space.key.path);
  const movable = hostId !== null && onMoveSpaces !== undefined;
  const move = (id: string, to: number): boolean => {
    if (hostId === null || onMoveSpaces === undefined) return false;
    const next = moveSpace(ids, id, to);
    if (next === null) return false;
    onMoveSpaces(hostId, next);
    return true;
  };
  const { drag, handle, swallowClick } = useSpaceDrag({
    section,
    list,
    ids,
    enabled: movable && !collapsed,
    isElsewhere: names.isElsewhere,
    onDrop: move,
  });
  const moveByKey = (event: KeyboardEvent<HTMLElement>, id: string): void => {
    const step = moveStep(event);
    if (step === 0 || !movable) return;
    event.preventDefault();
    const from = ids.indexOf(id);
    const row = event.currentTarget;
    if (move(id, step < 0 ? from - 1 : from + 2)) moved.current = row;
  };
  useLayoutEffect(() => {
    const element = moved.current;
    if (element === null) return;
    moved.current = null;
    // The row keeps its node, and React gives the focus back to it; it may now be out of view.
    if (typeof element.scrollIntoView === 'function') element.scrollIntoView({ block: 'nearest' });
  });
  const spaceButton = (path: string): HTMLElement | null =>
    list.current?.children[ids.indexOf(path)]?.querySelector<HTMLElement>('.space-button') ?? null;
  const entriesOf = (space: SpaceView, at: number, expanded: boolean, waiting: number): RailEntry[] => {
    if (actions === undefined) return [];
    const { key } = space;
    const away = connected ? null : `${host.name} isn't connected`;
    const { onAddTerminal } = actions;
    const step = (to: number) => () => {
      if (move(key.path, to)) moved.current = spaceButton(key.path);
    };
    const closing = actions.closing(key);
    const renaming = actions.renamingSpace(key);
    return [
      ...(onAddTerminal === undefined ? [] : [
        { id: 'add', label: 'Add terminal…', reason: away, onPick: () => onAddTerminal(key) }]),
      ...(renaming === null ? [] : [{
        id: 'rename', label: 'Rename…', reason: away ?? renaming.reason, onPick: () => actions.onRename?.({ space: key, terminal: null }, null),
      }]),
      ...(waiting === 0 || onShowWaiting === undefined ? [] : [
        { id: 'waiting', label: `Waiting for you (${waiting})`, onPick: () => onShowWaiting(key, spaceButton(key.path) ?? document.body) }]),
      ...(onSelectTerminal === undefined ? [] : [{
        id: 'fold', label: expanded ? 'Collapse' : 'Expand', reason: allSpaces ? 'All spaces is on' : null,
        onPick: () => onToggleSpace(spaceKeyId(key), expanded),
      }]),
      ...(!movable || ids.length < 2 ? [] : [
        { id: 'up', label: 'Move up', reason: at === 0 ? 'It is the first' : null, onPick: step(at - 1) },
        { id: 'down', label: 'Move down', reason: at === ids.length - 1 ? 'It is the last' : null, onPick: step(at + 2) }]),
      { id: 'folder', label: 'Copy folder', onPick: () => actions.onCopy(key.path, 'folder') },
      ...(closing === null ? [] : [{
        id: 'close', label: closing.label, reason: away ?? closing.reason, apart: true,
        onPick: (event: MouseEvent<HTMLElement>) => actions.onCloseSpace(key, spaceButton(key.path), event.detail === 0),
      }]),
    ];
  };
  // The number of a space that goes at 0 leaves the focus it had on the space.
  const focusedNumber = (): FocusedNumber | null => {
    const number = document.activeElement;
    return number?.matches('.space-waiting') === true && list.current?.contains(number) === true
      ? { number, row: number.closest('.space-row') } : null;
  };
  const keepOnSpace = (read: unknown): void => {
    const was = read as FocusedNumber | null;
    if (was === null || was.number.isConnected || document.activeElement !== document.body) return;
    was.row?.querySelector<HTMLElement>('.space-button')?.focus();
  };
  const summary =
    collapsed && live && hostId !== null ? attentionParts(hostAttention(host.spaces, seen, hostId)) : [];
  const retry = (): void => {
    setRetryError(null);
    port.retryHost(host.name).catch((cause: unknown) => {
      setRetryError(cause instanceof Error ? cause.message : String(cause));
    });
  };
  const detail =
    connection.kind === 'dropped' || connection.kind === 'failed' ? connection.detail : null;
  return (
    <section
      ref={section}
      aria-label={host.name}
      data-connection={connection.kind}
      data-dimmed={dimmed}
      data-collapsed={collapsed ? 'true' : undefined}
      data-dragging={drag === null ? undefined : 'true'}
    >
      <div className="host-header">
        {collapsible && hostId !== null && (
          <button
            type="button"
            className="host-disclosure"
            aria-label={`Spaces on ${host.name}`}
            aria-expanded={!collapsed}
            aria-controls={listId}
            onClick={() => onToggleHost?.(hostId, !collapsed)}
          >
            <span aria-hidden="true">{collapsed ? '▸' : '▾'}</span>
          </button>
        )}
        <h2>{host.name}</h2>
      </div>
      <p role="status" data-combine={host.combine}>
        <StateGlyph shape={host.combine === undefined ? connectionShape(connection.kind) : 'bang'} />
        {describeHost(host)}
      </p>
      {summary.length > 0 && (
        <p className="host-attention">
          <AttentionParts parts={summary} />
        </p>
      )}
      {detail !== null && <p className="detail">{detail}</p>}
      {connection.kind === 'failed' && (
        <>
          <div className="host-actions">
            {host.combine === 'older' && host.thisMac === true && onUpdate !== undefined && (
              <button type="button" onClick={onUpdate}>Update this Mac…</button>
            )}
            {host.combine === 'newer' && onNewerApp !== undefined && (
              <button type="button" onClick={onNewerApp}>Get the newer app</button>
            )}
            <button type="button" onClick={retry}>
              Retry
            </button>
          </div>
          {retryError !== null && (
            <p className="detail" role="alert">
              Retry failed: {retryError}
            </p>
          )}
        </>
      )}
      <BeforeUpdate read={focusedNumber} after={keepOnSpace} />
      <ul ref={list} id={listId} hidden={collapsed}>
        {spaces.map((space, index) => {
          const id = spaceKeyId(space.key);
          const path = space.key.path;
          const name = space.name;
          const isSelected = selected !== null && sameSpace(selected, space.key);
          const readOnly = readOnlySpaces.has(id);
          const waiting = waitingIn?.get(id) ?? 0;
          const row: NamedRow = {
            space: space.key, terminal: null, session: actionSessionOf(host),
            herdr: JSON.stringify(herdrIdsOf(space).sort()),
          };
          const parts =
            live && host.hostId !== null
              ? attentionParts(spaceAttention(space, seen, host.hostId))
              : [];
          const expanded =
            onSelectTerminal !== undefined &&
            (allSpaces ||
              disclosure.opened.has(id) ||
              (actions?.renamed != null && actions.renamed.terminal !== null && sameSpace(actions.renamed.space, space.key)) ||
              (isSelected && !disclosure.closed.has(id)));
          const tested = live && testing !== undefined ? testsIn(testing.tests, space.key) : [];
          // Each at its agent's terminal where that is in sight, and the rest here: the newest of them.
          const shownBelow = ({ terminal }: AgentTest): boolean => expanded && space.terminals.some(({ id }) => id === terminal);
          const test = tested.filter((each) => !shownBelow(each)).sort((a, b) => b.id - a.id)[0];
          const dropAt = drag?.target ?? null;
          const drop =
            dropAt === index ? 'before' : dropAt === spaces.length && index === spaces.length - 1 ? 'after' : undefined;
          return (
            <li
              key={id}
              data-space-id={id}
              data-dragging={drag?.id === path ? 'true' : undefined}
              data-drop={drop}
            >
              <div className="space-row">
                {onSelectTerminal !== undefined && (
                  <button
                    type="button"
                    className="space-disclosure"
                    aria-label={`Terminals in ${name}`}
                    aria-expanded={expanded}
                    disabled={allSpaces}
                    title={allSpaces ? 'All spaces is on' : undefined}
                    onClick={() => onToggleSpace(id, expanded)}
                    onKeyDown={(event) => moveByKey(event, path)}
                  >
                    <span aria-hidden="true">{expanded ? '▾' : '▸'}</span>
                  </button>
                )}
                {actions !== undefined && sameRow(actions.renamed, space.key, null) ? (
                  <RailNameField row={{ space: space.key, terminal: null }} name={name} actions={actions} />
                ) : (
                <button
                  type="button"
                  className="space-button"
                  title={space.key.path}
                  data-dimmed={dimmed}
                  data-read-only={readOnly ? 'true' : undefined}
                  aria-current={isSelected ? 'true' : undefined}
                  aria-keyshortcuts={movable ? 'Alt+ArrowUp Alt+ArrowDown' : undefined}
                  {...handle(path)}
                  onMouseDown={(event) => names.pressed(event, row)}
                  onClick={(event) => {
                    if (swallowClick(event)) return;
                    names.clicked(event);
                    onSelect(space.key);
                  }}
                  onDoubleClick={(event) => {
                    // What the host said for an earlier menu may be old: it is asked again.
                    const renaming = names.isDouble(event, row) && connected ? actions?.renamingSpace(space.key, true) : null;
                    if (renaming != null && renaming.reason === null) actions?.onRename?.({ space: space.key, terminal: null }, row.session, true);
                  }}
                  onKeyDown={(event) => {
                    // The Enter that ended a rename may still be held.
                    noRepeat(event);
                    moveByKey(event, path);
                  }}
                >
                  <span className="space-name">{name}</span>
                  {readOnly && <span className="read-only">read-only</span>}
                </button>
                )}
                {actions !== undefined && (
                  <RailMenu label={name} entries={() => entriesOf(space, index, expanded, waiting)} onOpen={() => actions.onSpaceMenu(space.key)} />
                )}
                {parts.length > 0 && (
                  <span className="space-attention">
                    <AttentionParts parts={parts} />
                  </span>
                )}
                {waiting > 0 && (
                  <button
                    type="button"
                    className="space-waiting"
                    aria-haspopup="dialog"
                    title={`${waiting} waiting for you: shows what has waited longest`}
                    onKeyDown={noRepeat}
                    onClick={(event) => onShowWaiting?.(space.key, event.currentTarget)}
                  >
                    <StateGlyph shape="flag" />
                    {waiting}{' '}
                    <span className="visually-hidden">waiting for you in {name}</span>
                  </button>
                )}
                {test !== undefined && testing !== undefined && (
                  <TestMark test={test} at={`${test.agentName} in ${name}`} watched={isWatched(testing, test)} onWatch={testing.onWatch} />
                )}
                {isSelected && addTerminal}
              </div>
              <RailNameFault row={{ space: space.key, terminal: null }} actions={actions} />
              {expanded && onSelectTerminal !== undefined && (
                <TerminalList
                  host={host}
                  space={space}
                  active={active}
                  seen={seen}
                  onSelectTerminal={onSelectTerminal}
                  onTerminalAction={
                    isSelected && onTerminalAction !== undefined
                      ? (terminal, action, opener, origin) =>
                          onTerminalAction(space.key, terminal, action, opener, origin)
                      : undefined
                  }
                  busy={busyTerminals}
                  inView={isSelected}
                  testing={testing === undefined ? undefined : { ...testing, tests: tested }}
                  actions={actions}
                  names={names}
                />
              )}
            </li>
          );
        })}
      </ul>
      {connected && host.spaces.length === 0 && !collapsed && <p>No spaces</p>}
    </section>
  );
}

const NO_SPACES: ReadonlySet<string> = new Set();
const NO_ACTIVE: ActiveTerminals = new Map();

/** The app keeps a selected key whose space has left the snapshot; the rail can't show it. */
function isListed(snapshot: HostsSnapshot, selected: SpaceKey | null): boolean {
  if (selected === null) return false;
  return snapshot.hosts.some((host) => host.spaces.some((space) => sameSpace(space.key, selected)));
}

/**
 * The left column: hosts, their spaces, and each space's terminals nested under it. The
 * selected space is open; the viewer can open others, or all of them with "All spaces".
 */
export function SpaceRail({
  snapshot,
  selected,
  port,
  readOnlySpaces = NO_SPACES,
  onSetUp,
  onGuide,
  onNewerApp,
  onSelect,
  active = NO_ACTIVE,
  onSelectTerminal,
  allSpaces = false,
  onToggleAllSpaces,
  addTerminal,
  seen = NO_SEEN,
  notices,
  tracker,
  testing,
  waitingIn,
  onShowWaiting,
  onTerminalAction,
  busyTerminals,
  onOpenSettings,
  rails,
  onMoveSpaces,
  onToggleHost,
  actions,
}: SpaceRailProps) {
  const { config, hosts } = snapshot;
  const names = useNameClicks(snapshot, selected);
  const [disclosure, setDisclosure] = useState<Disclosure>({
    opened: new Set(),
    closed: new Set(),
  });
  // A terminal's name is edited: the list it is in stays open after, for the focus and what is said.
  const edited = actions?.renamed ?? null;
  useEffect(() => {
    if (edited === null || edited.terminal === null) return;
    const id = spaceKeyId(edited.space);
    const inView = selected !== null && sameSpace(selected, edited.space);
    setDisclosure((current) => {
      if (current.opened.has(id) || (inView && !current.closed.has(id))) return current;
      const closed = new Set(current.closed);
      closed.delete(id);
      return { opened: new Set(current.opened).add(id), closed };
    });
  }, [edited]);
  const toggleSpace = (id: string, expanded: boolean): void => {
    setDisclosure((current) => {
      const opened = new Set(current.opened);
      const closed = new Set(current.closed);
      if (expanded) {
        opened.delete(id);
        closed.add(id);
      } else {
        closed.delete(id);
        opened.add(id);
      }
      return { opened, closed };
    });
  };
  const spaces = (
    <>
      <div className="rail-header">
        <div className="rail-brand">
          <img src={logoUrl} alt="" width={29} height={28} />
          <span className="rail-brand__name">Combine</span>
        </div>
        {onToggleAllSpaces !== undefined && (
          <button type="button" aria-pressed={allSpaces} onClick={onToggleAllSpaces}>
            All spaces
          </button>
        )}
      </div>
      {notices}
      {config.error !== null ? (
        <>
          <p role="alert">{config.error}</p>
          <p className="config-hint">
            Fix <code>{config.path}</code> and restart Combine. Combine has not changed the file.
          </p>
        </>
      ) : hosts.length === 0 ? (
        <div className="rail-start">
          <p className="config-hint">Combine isn’t connected to a machine yet.</p>
          {onSetUp !== undefined && (
            <button type="button" onClick={onSetUp}>Set up this Mac</button>
          )}
          <p className="config-hint">
            {onSetUp !== undefined ? 'Or add another machine to ' : 'Add your machines to '}<code>{config.path}</code>.
          </p>
          {onSetUp === undefined && onGuide !== undefined && (
            <button type="button" onClick={onGuide}>Open the guide</button>
          )}
        </div>
      ) : (
        hosts.map((host) => (
          <HostSection
            key={host.name}
            host={host}
            selected={selected}
            port={port}
            readOnlySpaces={readOnlySpaces}
            onSelect={onSelect}
            active={active}
            onSelectTerminal={onSelectTerminal}
            allSpaces={allSpaces}
            disclosure={disclosure}
            onToggleSpace={toggleSpace}
            addTerminal={addTerminal}
            seen={seen}
            onTerminalAction={onTerminalAction}
            busyTerminals={busyTerminals}
            rail={(host.hostId === null ? undefined : rails?.get(host.hostId)) ?? NO_RAIL}
            onMoveSpaces={onMoveSpaces}
            onToggleHost={onToggleHost}
            testing={testing}
            waitingIn={waitingIn}
            onShowWaiting={onShowWaiting}
            actions={actions}
            names={names}
            onUpdate={onSetUp}
            onNewerApp={onNewerApp}
          />
        ))
      )}
      {onSelectTerminal !== undefined &&
        !allSpaces &&
        hosts.length > 0 &&
        !isListed(snapshot, selected) && (
        <p className="rail-hint">Select a space to see its terminals.</p>
      )}
    </>
  );
  return (
    <nav aria-label="Spaces">
      {tracker === undefined ? spaces : <div className="rail-scroll">{spaces}</div>}
      {tracker}
      {onOpenSettings !== undefined && (
        <button type="button" className="rail-settings" onClick={onOpenSettings}>
          Settings
        </button>
      )}
    </nav>
  );
}
