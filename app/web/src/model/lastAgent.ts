import type { Dict } from './dict';
import type { HostView, TerminalSummary } from './hosts';
import type { TermId } from './ids';
import { type LayoutNode, shownPanel } from './layout';
import { type SpaceKey, sameSpace, spaceKeyId } from './space';
import { type ActionSession, actionSessionOf } from './terminalActions';
import { type TerminalTabsContext, terminalTabEntry } from './terminalTabs';

/** Per space (by `spaceKeyId`): the terminal of the last tile that gained the focus while showing an agent. */
export type LastAgents = ReadonlyMap<string, { terminal: TermId; instance: string | null }>;

/** A remembered agent that is still there to receive a request. */
export interface LastAgent {
  terminal: TerminalSummary;
  session: ActionSession;
}

function findTile(root: LayoutNode, tile: string): Extract<LayoutNode, { type: 'tile' }> | null {
  if (root.type === 'tile') return root.id === tile ? root : null;
  return findTile(root.a, tile) ?? findTile(root.b, tile);
}

/** The terminal a tile's shown tab holds, whether it follows the active terminal or is pinned; else null. */
export function shownTerminal(
  root: LayoutNode,
  tile: string,
  activeTabs: Readonly<Dict<string>>,
  ctx: TerminalTabsContext,
): TerminalSummary | null {
  const found = findTile(root, tile);
  if (found === null) return null;
  const tab = shownPanel(found, activeTabs);
  if (tab === null) return null;
  const entry = terminalTabEntry(tab, ctx);
  if (entry === null) return null;
  return entry.kind === 'follow-active' || entry.kind === 'pinned' ? entry.terminal : null;
}

/**
 * The records after a tile gained the focus showing `shown`. Only a terminal that reports an agent
 * status and has not exited is remembered; any other focus returns the same map.
 */
export function noteFocusedTerminal(
  records: LastAgents,
  space: SpaceKey,
  shown: TerminalSummary | null,
  instance: string | null,
): LastAgents {
  if (shown === null || shown.agent === null || shown.state === 'exited') return records;
  const next = new Map(records);
  next.set(spaceKeyId(space), { terminal: shown.id, instance });
  return next;
}

/**
 * The remembered agent of a space if it still counts: the host's list is live, the backend is the
 * same instance, and the space lists the terminal, not exited, still reporting an agent status.
 */
export function currentLastAgent(records: LastAgents, space: SpaceKey, host: HostView): LastAgent | null {
  const record = records.get(spaceKeyId(space));
  if (record === undefined) return null;
  const session = actionSessionOf(host);
  if (session === null || host.backend?.instance !== record.instance) return null;
  const listed = host.spaces.find((candidate) => sameSpace(candidate.key, space));
  const terminal = listed?.terminals.find((candidate) => candidate.id === record.terminal);
  if (terminal === undefined || terminal.state === 'exited' || terminal.agent === null) return null;
  return { terminal, session };
}
