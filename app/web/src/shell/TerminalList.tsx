import { type HostView, type SpaceView, isConnected } from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, folderName, spaceKeyId } from '../model/space';
import { StateGlyph, terminalStateShape } from '../panels/StateGlyph';

export type ActiveTerminals = ReadonlyMap<string, TermId>;

interface TerminalListProps {
  host: HostView;
  space: SpaceView;
  active: ActiveTerminals;
  onSelectTerminal: (space: SpaceKey, id: TermId) => void;
}

/** A space's terminals, nested under its row in the left column. */
export function TerminalList({ host, space, active, onSelectTerminal }: TerminalListProps) {
  const dimmed = isConnected(host) ? 'false' : 'true';
  const folder = folderName(space.key.path);
  if (space.terminals.length === 0) {
    return <p className="space-terminals">No terminals in this space.</p>;
  }
  return (
    <ul className="space-terminals" aria-label={`Terminals in ${folder}`}>
      {space.terminals.map((terminal) => {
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
              aria-label={`${terminal.name}, ${terminal.command}, ${terminal.state}`}
              onClick={() => onSelectTerminal(space.key, terminal.id)}
            >
              <StateGlyph shape={terminalStateShape(terminal.state)} />
              <span className="name">{terminal.name}</span>
              <span className="command">{terminal.command}</span>
              <span className="state">{terminal.state}</span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}
