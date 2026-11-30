import type { HostsSnapshot, TerminalSummary } from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, sameSpace } from '../model/space';
import { type ActionSession, actionSessionOf, sameSession } from '../model/terminalActions';

/**
 * The "End terminal?" question, as it was asked: about one terminal of one space, as the live
 * list of one session showed it.
 */
export interface EndQuestion {
  space: SpaceKey;
  terminal: TermId;
  name: string;
  session: ActionSession;
}

/** A listed terminal with the session whose live list shows it. */
export interface ActionableTerminal {
  terminal: TerminalSummary;
  session: ActionSession;
}

/**
 * The terminal the host lists in `space`, when that host is connected and its list is a live one
 * of this connection; otherwise `null`. A list kept from the last connection offers nothing.
 */
export function listedTerminal(
  snapshot: HostsSnapshot | null,
  space: SpaceKey,
  id: TermId,
): ActionableTerminal | null {
  if (snapshot === null) return null;
  for (const host of snapshot.hosts) {
    if (host.hostId !== space.hostId) continue;
    const session = actionSessionOf(host);
    if (session === null) continue;
    for (const listed of host.spaces) {
      if (!sameSpace(listed.key, space)) continue;
      const terminal = listed.terminals.find((candidate) => candidate.id === id);
      return terminal === undefined ? null : { terminal, session };
    }
  }
  return null;
}

/**
 * Whether the terminal an end question names is still listed in its space, still running, by a
 * live list of the same connection and backend instance.
 */
export function endQuestionStillMatches(
  snapshot: HostsSnapshot | null,
  question: EndQuestion,
): boolean {
  const listed = listedTerminal(snapshot, question.space, question.terminal);
  return (
    listed !== null &&
    listed.terminal.state === 'running' &&
    sameSession(listed.session, question.session)
  );
}
