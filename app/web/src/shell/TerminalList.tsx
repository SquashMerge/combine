import { type Seen, agentBadge, seenTurn, terminalKey } from '../model/agent';
import {
  type HostView,
  type SpaceView,
  type TerminalSummary,
  isConnected,
  isLive,
} from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, folderName, spaceKeyId } from '../model/space';
import { type TerminalActionKind, actionsLive, terminalActionFor } from '../model/terminalActions';
import { StateGlyph, agentStateShape, terminalStateShape } from '../panels/StateGlyph';
import type { CloseOpener } from './closeQuestion';

export type ActiveTerminals = ReadonlyMap<string, TermId>;

interface TerminalListProps {
  host: HostView;
  space: SpaceView;
  active: ActiveTerminals;
  /** The `done` turns this client has viewed. */
  seen: Seen;
  onSelectTerminal: (space: SpaceKey, id: TermId) => void;
  /** Offers End on a running row and Remove on an exited one; without it no row has an action. */
  onTerminalAction?: (
    terminal: TerminalSummary,
    action: TerminalActionKind,
    opener: CloseOpener,
  ) => void;
  /** The terminals with an action in flight, by `terminalKey`. */
  busy?: ReadonlySet<string>;
}

const ACTION_WORDING = {
  end: { label: 'End terminal…', glyph: '■' },
  remove: { label: 'Remove terminal', glyph: '×' },
} as const;

/** A space's terminals, nested under its row in the left column. */
export function TerminalList({
  host,
  space,
  active,
  seen,
  onSelectTerminal,
  onTerminalAction,
  busy,
}: TerminalListProps) {
  const dimmed = isConnected(host) ? 'false' : 'true';
  const folder = folderName(space.key.path);
  const live = isLive(host);
  if (space.terminals.length === 0) {
    return <p className="space-terminals">No terminals in this space.</p>;
  }
  return (
    <ul className="space-terminals" aria-label={`Terminals in ${folder}`}>
      {space.terminals.map((terminal) => {
        const badge = live
          ? agentBadge(
              terminal.agent,
              host.hostId === null ? undefined : seenTurn(seen, terminalKey(host.hostId, terminal.id)),
            )
          : null;
        const isActive = active.get(spaceKeyId(space.key)) === terminal.id;
        const action =
          onTerminalAction !== undefined && actionsLive(host)
            ? terminalActionFor(terminal.state)
            : null;
        const wording = action === null ? null : ACTION_WORDING[action];
        // A busy button stays focusable (aria-disabled, not disabled): the End question returns the
        // focus to it in the same render that marks it busy, and a disabled button can't take it.
        const busyNow =
          host.hostId !== null && busy?.has(terminalKey(host.hostId, terminal.id)) === true;
        return (
          <li
            key={terminal.id}
            data-term-id={terminal.id}
            data-dimmed={dimmed}
            aria-current={isActive ? 'true' : undefined}
            data-actionable={action === null ? undefined : 'true'}
          >
            <button
              type="button"
              className="terminal-entry"
              data-agent={badge?.state}
              aria-label={`${terminal.name}, ${terminal.command}, ${terminal.state}${badge === null ? '' : `, agent ${badge.text}`}`}
              onClick={() => onSelectTerminal(space.key, terminal.id)}
            >
              <StateGlyph shape={terminalStateShape(terminal.state)} />
              <span className="name">{terminal.name}</span>
              <span className="command">{terminal.command}</span>
              <span className="state">{terminal.state}</span>
              {badge !== null && (
                <span
                  className="agent-badge"
                  data-attention={badge.attention ? 'true' : 'false'}
                  title={badge.tooltip ?? undefined}
                >
                  <StateGlyph shape={agentStateShape(badge.state, badge.attention)} />
                  <span className="agent-word">{badge.text}</span>
                </span>
              )}
            </button>
            {action !== null && wording !== null && (
              <button
                type="button"
                className="terminal-action"
                aria-label={`${wording.label}: ${terminal.name}`}
                title={`${wording.label}: ${terminal.name}`}
                aria-disabled={busyNow ? 'true' : undefined}
                onClick={(event) => {
                  if (busyNow) return;
                  onTerminalAction?.(terminal, action, event.detail === 0 ? 'key' : 'pointer');
                }}
              >
                <span aria-hidden="true">{wording.glyph}</span>
              </button>
            )}
          </li>
        );
      })}
    </ul>
  );
}
