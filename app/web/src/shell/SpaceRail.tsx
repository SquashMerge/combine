import { type ReactNode, useState } from 'react';
import { NO_SEEN, type Seen, attentionParts, spaceAttention } from '../model/agent';
import {
  type HostView,
  type HostsSnapshot,
  type TerminalSummary,
  isConnected,
  isLive,
} from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, sameSpace, spaceKeyId } from '../model/space';
import type { ActionSession, TerminalActionKind } from '../model/terminalActions';
import type { HostsPort } from '../ipc/port';
import { StateGlyph, type GlyphShape } from '../panels/StateGlyph';
import { connectionShape, describeConnection } from './connectionText';
import type { CloseOpener } from './closeQuestion';
import { sortSpaces } from './order';
import { type ActiveTerminals, TerminalList } from './TerminalList';
import logoUrl from './combine-icon-small.svg';

interface SpaceRailProps {
  snapshot: HostsSnapshot;
  selected: SpaceKey | null;
  port: HostsPort;
  readOnlySpaces?: ReadonlySet<string>;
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
}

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
}: HostSectionProps) {
  const { connection } = host;
  const [retryError, setRetryError] = useState<string | null>(null);
  const connected = isConnected(host);
  const live = isLive(host);
  const dimmed = connected ? 'false' : 'true';
  const retry = (): void => {
    setRetryError(null);
    port.retryHost(host.name).catch((cause: unknown) => {
      setRetryError(cause instanceof Error ? cause.message : String(cause));
    });
  };
  const detail =
    connection.kind === 'dropped' || connection.kind === 'failed' ? connection.detail : null;
  return (
    <section aria-label={host.name} data-connection={connection.kind} data-dimmed={dimmed}>
      <h2>{host.name}</h2>
      <p role="status">
        <StateGlyph shape={connectionShape(connection.kind)} />
        {describeConnection(connection)}
      </p>
      {detail !== null && <p className="detail">{detail}</p>}
      {connection.kind === 'failed' && (
        <>
          <button type="button" onClick={retry}>
            Retry
          </button>
          {retryError !== null && (
            <p className="detail" role="alert">
              Retry failed: {retryError}
            </p>
          )}
        </>
      )}
      <ul>
        {sortSpaces(host.spaces).map((space) => {
          const id = spaceKeyId(space.key);
          const name = space.name;
          const isSelected = selected !== null && sameSpace(selected, space.key);
          const readOnly = readOnlySpaces.has(id);
          const parts =
            live && host.hostId !== null
              ? attentionParts(spaceAttention(space, seen, host.hostId))
              : [];
          const expanded =
            onSelectTerminal !== undefined &&
            (allSpaces ||
              disclosure.opened.has(id) ||
              (isSelected && !disclosure.closed.has(id)));
          return (
            <li key={id} data-space-id={id}>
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
                  >
                    <span aria-hidden="true">{expanded ? '▾' : '▸'}</span>
                  </button>
                )}
                <button
                  type="button"
                  className="space-button"
                  title={space.key.path}
                  data-dimmed={dimmed}
                  data-read-only={readOnly ? 'true' : undefined}
                  aria-current={isSelected ? 'true' : undefined}
                  onClick={() => onSelect(space.key)}
                >
                  <span className="space-name">{name}</span>
                  {readOnly && <span className="read-only">read-only</span>}
                </button>
                {parts.length > 0 && (
                  <span className="space-attention">
                    {parts.map((part) => (
                      <span key={part.state} data-state={part.state}>
                        <StateGlyph shape={ATTENTION_SHAPES[part.state]} />
                        {part.text}
                      </span>
                    ))}
                  </span>
                )}
                {isSelected && addTerminal}
              </div>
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
                />
              )}
            </li>
          );
        })}
      </ul>
      {connected && host.spaces.length === 0 && <p>No spaces</p>}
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
  onSelect,
  active = NO_ACTIVE,
  onSelectTerminal,
  allSpaces = false,
  onToggleAllSpaces,
  addTerminal,
  seen = NO_SEEN,
  notices,
  onTerminalAction,
  busyTerminals,
  onOpenSettings,
}: SpaceRailProps) {
  const { config, hosts } = snapshot;
  const [disclosure, setDisclosure] = useState<Disclosure>({
    opened: new Set(),
    closed: new Set(),
  });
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
  return (
    <nav aria-label="Spaces">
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
        <p className="config-hint">No hosts yet. Add them to <code>{config.path}</code>.</p>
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
          />
        ))
      )}
      {onSelectTerminal !== undefined &&
        !allSpaces &&
        hosts.length > 0 &&
        !isListed(snapshot, selected) && (
        <p className="rail-hint">Select a space to see its terminals.</p>
      )}
      {onOpenSettings !== undefined && (
        <button type="button" className="rail-settings" onClick={onOpenSettings}>
          Settings
        </button>
      )}
    </nav>
  );
}
