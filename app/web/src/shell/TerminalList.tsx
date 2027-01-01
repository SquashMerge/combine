import { type MouseEvent, type ReactNode, useId, useRef } from 'react';
import { type Seen, agentBadge, seenTurn, terminalKey } from '../model/agent';
import {
  type HostView,
  type SubscriptionDelivery,
  type SpaceView,
  type TerminalSummary,
  isConnected,
  isLive,
} from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, spaceKeyId } from '../model/space';
import {
  type ActionSession,
  type TerminalActionKind,
  sameSession,
  actionSessionOf,
  sessionKey,
  terminalActionFor,
} from '../model/terminalActions';
import { type AgentTest, newestOf, ofSameAgent } from '../model/agentTests';
import { StateGlyph, agentStateShape, terminalStateShape } from '../panels/StateGlyph';
import type { CloseOpener } from './closeQuestion';
import { type RailActions, type RailEntry, RailMenu, RailNameFault, RailNameField, sameRow } from './RailMenu';
import { TestMark } from './TestMark';
import { noRepeat } from './trackerParts';
import type { NameClicks, NamedRow } from './useNameClicks';

export type ActiveTerminals = ReadonlyMap<string, TermId>;

/** The agents' tests, the one in the window, and what a press on a mark does. */
export interface Testing {
  tests: readonly AgentTest[];
  watched: AgentTest | null;
  onWatch: (test: AgentTest) => void;
}

export const isWatched = ({ watched }: Testing, test: AgentTest): boolean => watched !== null && ofSameAgent(watched, test);

interface TerminalListProps {
  host: HostView;
  space: SpaceView;
  active: ActiveTerminals;
  /** The `done` turns this client has viewed. */
  seen: Seen;
  onSelectTerminal: (space: SpaceKey, id: TermId) => void;
  /**
   * Offers End on a running row and Remove on an exited one; without it no row has an action.
   * `origin` is the session of the list the press began on, which the action must still match.
   */
  onTerminalAction?: (
    terminal: TerminalSummary,
    action: TerminalActionKind,
    opener: CloseOpener,
    origin: ActionSession,
  ) => void;
  /** The terminals with an action in flight, by `terminalKey`. */
  busy?: ReadonlySet<string>;
  /** The space is the selected one. */
  inView?: boolean;
  /** The pages that the space's agents test, and the window that shows them. */
  testing?: Testing | undefined;
  /** What the menus of the rows do. Without it they have none. */
  actions?: RailActions | undefined;
  /** Tells a double click on a name. Without it none renames. */
  names?: NameClicks | undefined;
}

const ACTION_WORDING = {
  end: { label: 'End terminal…', glyph: '■' },
  remove: { label: 'Remove terminal', glyph: '×' },
} as const;

const SESSION_TOOLTIP =
  "Gets this space's events in its inbox; not matched to a terminal. Stop it from the command palette.";

function EventsMark({ delivery, id }: { delivery: SubscriptionDelivery; id?: string }) {
  const words =
    delivery === 'inbox'
      ? "Combine sends events to this agent's inbox"
      : 'Combine types events here';
  return (
    <span
      id={id}
      className="events-mark"
      data-events-mark={delivery}
      role="img"
      aria-label={words}
      title={words}
    >
      ↯
    </span>
  );
}

/**
 * A space's terminals, nested under its row in the left column, then a row for each subscribed
 * agent session matched to none of them.
 */
export function TerminalList({
  host,
  space,
  active,
  seen,
  onSelectTerminal,
  onTerminalAction,
  busy,
  inView = false,
  testing,
  actions,
  names,
}: TerminalListProps) {
  // The button a press began on, with its action and the session of its list, kept until a click.
  // A button that outlived a change of either (it shouldn't, being keyed on both) answers for the
  // session it was pressed in, and does nothing if its action changed under the press.
  const markIds = useId();
  const pressed = useRef<{
    button: Element;
    action: TerminalActionKind;
    session: ActionSession;
  } | null>(null);
  const session = onTerminalAction === undefined ? null : actionSessionOf(host);
  const dimmed = isConnected(host) ? 'false' : 'true';
  const name = space.name;
  const live = isLive(host);
  const sessions = live ? space.sessions : [];
  const entriesOf = (terminal: TerminalSummary, opened: ActionSession | null): RailEntry[] => {
    if (actions === undefined) return [];
    const { key } = space;
    const { onEnd, onRename } = actions;
    const session = actionSessionOf(host);
    const away = isConnected(host) ? 'Its host has not sent its terminals yet' : `${host.name} isn't connected`;
    const reason = session === null ? away : null;
    // After a reconnect the same ID may be another terminal's: what is done to one is only for the
    // one the menu was opened on, also when a press began before.
    const same = opened !== null && session !== null && sameSession(opened, session);
    const other = reason ?? (same ? null : 'Its host has reconnected');
    const action = terminalActionFor(terminal.state);
    const busyNow = host.hostId !== null && busy?.has(terminalKey(host.hostId, terminal.id)) === true;
    const { cwd } = terminal;
    return [
      { id: 'show', label: 'Show', onPick: () => onSelectTerminal(key, terminal.id) },
      ...(inView ? [{
        id: 'here', label: 'Show in the focused tile', reason: reason ?? actions.tileRefusal(terminal.id),
        onPick: () => actions.onShowInFocusedTile(key, terminal.id),
      }] : []),
      ...(terminal.state === 'exited' ? [] : [
        { id: 'input', label: 'Take input', reason, onPick: () => actions.onTakeInput(key, terminal.id) }]),
      ...(onRename === undefined ? [] : [
        { id: 'rename', label: 'Rename…', reason: other, onPick: () => onRename({ space: key, terminal: terminal.id }, opened) }]),
      ...(!live || terminal.subscribed === null ? [] : [
        { id: 'events', label: 'Stop events', reason: other, onPick: () => { if (opened !== null) actions.onStopEvents(key, terminal.id, opened); } }]),
      ...(cwd === undefined ? [] : [{ id: 'folder', label: 'Copy folder', onPick: () => actions.onCopy(cwd, 'folder') }]),
      // As `hc` takes it; Combine puts the backend before it.
      { id: 'address', label: 'Copy address', onPick: () => actions.onCopy(terminal.id.replace(/^hc:/, ''), 'address') },
      ...(action === null || onEnd === undefined ? [] : [{
        id: action, label: ACTION_WORDING[action].label, apart: true,
        reason: other ?? (busyNow ? 'It is under way' : null),
        onPick: (event: MouseEvent<HTMLElement>) => {
          if (opened !== null) onEnd(key, terminal, action, event.detail === 0 ? 'key' : 'pointer', opened);
        },
      }]),
    ];
  };
  if (space.terminals.length === 0 && sessions.length === 0) {
    return <p className="space-terminals">No terminals in this space.</p>;
  }
  return (
    <ul className="space-terminals" aria-label={`Terminals in ${name}`}>
      {space.terminals.map((terminal) => {
        const badge = live
          ? agentBadge(
              terminal.agent,
              host.hostId === null ? undefined : seenTurn(seen, terminalKey(host.hostId, terminal.id)),
            )
          : null;
        const isActive = active.get(spaceKeyId(space.key)) === terminal.id;
        const action = session === null ? null : terminalActionFor(terminal.state);
        const wording = action === null ? null : ACTION_WORDING[action];
        // A busy button stays focusable (aria-disabled, not disabled): the End question returns the
        // focus to it in the same render that marks it busy, and a disabled button can't take it.
        const busyNow =
          host.hostId !== null && busy?.has(terminalKey(host.hostId, terminal.id)) === true;
        const delivery = live ? terminal.subscribed : null;
        const marked = delivery !== null;
        const markId = `${markIds}-${terminal.id}`;
        const known = live ? testing?.tests.find((each) => each.terminal === terminal.id) : undefined;
        const test = known === undefined || testing === undefined ? null : newestOf(testing.tests, known);
        const row: NamedRow = { space: space.key, terminal: terminal.id, session: actionSessionOf(host), herdr: '' };
        const parts = (named: ReactNode) => (
          <>
            <StateGlyph shape={terminalStateShape(terminal.state)} />
            {named}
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
          </>
        );
        return (
          <li
            key={terminal.id}
            data-term-id={terminal.id}
            data-dimmed={dimmed}
            aria-current={isActive ? 'true' : undefined}
            data-actionable={action === null ? undefined : 'true'}
            data-marked={marked || test !== null ? 'true' : undefined}
          >
            {actions !== undefined && sameRow(actions.renamed, space.key, terminal.id) ? (
              <div className="terminal-entry" data-agent={badge?.state}>
                {parts(<RailNameField row={{ space: space.key, terminal: terminal.id }} name={terminal.name} actions={actions} />)}
              </div>
            ) : (
              <button
                type="button"
                className="terminal-entry"
                aria-describedby={marked ? markId : undefined}
                data-agent={badge?.state}
                aria-label={`${terminal.name}, ${terminal.command}, ${terminal.state}${badge === null ? '' : `, agent ${badge.text}`}`}
                onMouseDown={(event) => names?.pressed(event, row)}
                onClick={(event) => {
                  names?.clicked(event);
                  onSelectTerminal(space.key, terminal.id);
                }}
                onDoubleClick={(event) => {
                  if (names?.isDouble(event, row) === true) actions?.onRename?.({ space: space.key, terminal: terminal.id }, row.session);
                }}
                // The Enter that ended a rename may still be held.
                onKeyDown={noRepeat}
              >
                {parts(<span className="name">{terminal.name}</span>)}
              </button>
            )}
            {actions !== undefined && <RailMenu label={terminal.name} session={actionSessionOf(host)} entries={(opened) => entriesOf(terminal, opened)} />}
            {delivery !== null && <EventsMark id={markId} delivery={delivery} />}
            {test !== null && testing !== undefined && (
              <TestMark test={test} at={terminal.name} watched={isWatched(testing, test)} onWatch={testing.onWatch} />
            )}
            {action !== null && wording !== null && session !== null && (
              <button
                // A new session or action (End becoming Remove when the program exits) replaces the
                // button; while both stay, so does it, for focus and the busy mark.
                key={`${action}:${sessionKey(session)}`}
                type="button"
                className="terminal-action"
                aria-label={`${wording.label}: ${terminal.name}`}
                title={`${wording.label}: ${terminal.name}`}
                aria-disabled={busyNow ? 'true' : undefined}
                onPointerDown={(event) => {
                  pressed.current = { button: event.currentTarget, action, session };
                }}
                onKeyDown={(event) => {
                  if (!event.repeat && (event.key === ' ' || event.key === 'Enter')) {
                    pressed.current = { button: event.currentTarget, action, session };
                  }
                }}
                onClick={(event) => {
                  const press = pressed.current?.button === event.currentTarget ? pressed.current : null;
                  pressed.current = null;
                  if (busyNow) return;
                  // A press begun on End never finishes as Remove, nor the other way round.
                  if (press !== null && press.action !== action) return;
                  const origin = press === null ? session : press.session;
                  onTerminalAction?.(terminal, action, event.detail === 0 ? 'key' : 'pointer', origin);
                }}
              >
                <span aria-hidden="true">{wording.glyph}</span>
              </button>
            )}
            <RailNameFault row={{ space: space.key, terminal: terminal.id }} actions={actions} />
          </li>
        );
      })}
      {sessions.map((listed) => (
        <li key={`session:${listed.id}`} className="session-row" title={SESSION_TOOLTIP}>
          <span className="name">
            {listed.title === null ? `${listed.agent} session` : `${listed.agent}: ${listed.title}`}
          </span>
          <EventsMark delivery="inbox" />
        </li>
      ))}
    </ul>
  );
}
