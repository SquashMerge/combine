import { type Seen, agentBadge, seenTurn, terminalKey } from '../model/agent';
import { type HostView, type SpaceView, isConnected, isLive } from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, folderName, spaceKeyId } from '../model/space';
import { StateGlyph, agentStateShape, terminalStateShape } from '../panels/StateGlyph';

export type ActiveTerminals = ReadonlyMap<string, TermId>;

interface TerminalListProps {
  host: HostView;
  space: SpaceView;
  active: ActiveTerminals;
  /** The `done` turns this client has viewed. */
  seen: Seen;
  onSelectTerminal: (space: SpaceKey, id: TermId) => void;
}

/** A space's terminals, nested under its row in the left column. */
export function TerminalList({ host, space, active, seen, onSelectTerminal }: TerminalListProps) {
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
        return (
          <li
            key={terminal.id}
            data-term-id={terminal.id}
            data-dimmed={dimmed}
            aria-current={isActive ? 'true' : undefined}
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
          </li>
        );
      })}
    </ul>
  );
}
