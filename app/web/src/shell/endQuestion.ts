import type { HostsSnapshot, TerminalSummary } from '../model/hosts';
import { isConnected } from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, sameSpace } from '../model/space';

/** The "End terminal?" question, as it was asked: about one terminal of one space. */
export interface EndQuestion {
  space: SpaceKey;
  terminal: TermId;
  name: string;
}

/** The terminal the host lists in `space`, when that host is connected; otherwise `null`. */
export function listedTerminal(
  snapshot: HostsSnapshot | null,
  space: SpaceKey,
  id: TermId,
): TerminalSummary | null {
  if (snapshot === null) return null;
  for (const host of snapshot.hosts) {
    if (!isConnected(host) || host.hostId !== space.hostId) continue;
    for (const listed of host.spaces) {
      if (!sameSpace(listed.key, space)) continue;
      return listed.terminals.find((terminal) => terminal.id === id) ?? null;
    }
  }
  return null;
}

/** Whether the terminal an end question names is still listed in its space and still running. */
export function endQuestionStillMatches(
  snapshot: HostsSnapshot | null,
  question: EndQuestion,
): boolean {
  return listedTerminal(snapshot, question.space, question.terminal)?.state === 'running';
}
