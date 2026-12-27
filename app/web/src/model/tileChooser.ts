import type { TerminalSummary } from './hosts';
import type { TermId } from './ids';
import { type LayoutNode, type LayoutSnapshot, layoutTiles, tabOfTile } from './layout';
import type { LastAgent } from './lastAgent';
import { type ActionSession, sameSession } from './terminalActions';
import { TRACKER_TAB, WEB_TAB, terminalTabId } from './terminalTabs';

export const NO_SPAWN = "Terminals can't be started here";
export const NO_PROMPT_PORT = 'Not available';
export const NO_AGENT_TERMINAL = 'No agent terminal in this space';
export const NO_FOCUSED_AGENT = 'Click an agent terminal first';

/** The most UTF-16 units a description may hold, once cleaned. */
export const DESCRIBE_MAX_LENGTH = 4000;

/** An option of the chooser: enabled, or disabled with the reason it shows. */
export type ChooserOption = { enabled: true } | { enabled: false; reason: string };

export type DescribeOption =
  | { enabled: true; agent: TerminalSummary; session: ActionSession; label: string }
  | { enabled: false; reason: string };

export function herdrOption(hasSpawnPort: boolean): ChooserOption {
  return hasSpawnPort ? { enabled: true } : { enabled: false, reason: NO_SPAWN };
}

/**
 * The Describe option. Its reasons apply in order: no way to send a prompt, no live agent terminal
 * in the space, no remembered agent, the daemon's refusal of that agent. The label is the
 * terminal's name, with the host's when more than one host is configured.
 */
export function describeOption(
  hasPromptPort: boolean,
  spaceTerminals: readonly TerminalSummary[],
  lastAgent: LastAgent | null,
  hostName: string,
  hostCount: number,
): DescribeOption {
  if (!hasPromptPort) return { enabled: false, reason: NO_PROMPT_PORT };
  if (!spaceTerminals.some((terminal) => terminal.agent !== null && terminal.state !== 'exited')) {
    return { enabled: false, reason: NO_AGENT_TERMINAL };
  }
  if (lastAgent === null) return { enabled: false, reason: NO_FOCUSED_AGENT };
  const { terminal, session } = lastAgent;
  if (terminal.promptRefusal !== null) return { enabled: false, reason: terminal.promptRefusal };
  const label = hostCount > 1 ? `${terminal.name} on ${hostName}` : terminal.name;
  return { enabled: true, agent: terminal, session, label };
}

type Recipient = Extract<DescribeOption, { enabled: true }>;

/** The same agent on the same backend session: Send may go to `b` when the dialog shows `a`. */
export function sameRecipient(a: Recipient, b: Recipient): boolean {
  return a.agent.id === b.agent.id && sameSession(a.session, b.session);
}

/**
 * The terminals in `to` by their labels, that of `now`, the terminal the dialog shows, being its
 * present one. A terminal that shares its label with another of these has its ID after it.
 */
export function toldApart(to: ReadonlyMap<TermId, string>, now: Recipient): string {
  const labels = new Map(to).set(now.agent.id, now.label);
  const shared = (label: string) => [...labels.values()].filter((other) => other === label).length > 1;
  const named = (id: TermId, label: string) => (shared(label) ? `${label} · ${id}` : label);
  return [...to].map(([id, label]) => named(id, labels.get(id) ?? label)).join(' and ');
}

/** Two Describe options that show the same thing: the same recipient and label, or the same reason. */
export function sameDescribe(a: DescribeOption, b: DescribeOption): boolean {
  if (a.enabled && b.enabled) return sameRecipient(a, b) && a.label === b.label;
  if (!a.enabled && !b.enabled) return a.reason === b.reason;
  return false;
}

/** The note shown when the recipient is not the one the dialog showed before. */
export function changedRecipientText(label: string): string {
  return `The agent for this request changed. It now goes to ${label}: press Send again to confirm.`;
}

/** The description without its control characters, other than line feed and tab. */
export function cleanDescription(text: string): string {
  return text.replace(/[\u0000-\u0008\u000B-\u001F\u007F-\u009F]/g, '');
}

/** The request sent to the agent, or null when the cleaned description is blank or too long. */
export function describeRequest(tile: string, description: string): string | null {
  const cleaned = cleanDescription(description);
  if (cleaned.trim() === '' || cleaned.length > DESCRIBE_MAX_LENGTH) return null;
  return `Please build a Combine panel for this space and show it in tile "${tile}": call create_panel (or create a plugin panel) with placement "${tile}". What the user asked for:\n${cleaned}`;
}

export type PinTarget = { kind: 'pin'; tab: string } | { kind: 'fallback' };

/**
 * Whether a spawned terminal can be pinned in the target tile: the layout is live and writable,
 * holds the tile, in any layout tab, the backend instance is known and the terminal has a valid tab
 * that no tile of that layout tab holds.
 */
export function pinTarget(
  layout: LayoutSnapshot | null,
  tile: string,
  instance: string | null,
  terminal: TermId,
): PinTarget {
  if (layout === null || layout.readOnly || instance === null) return { kind: 'fallback' };
  const holder = tabOfTile(layout.tabs, tile);
  if (holder === null) return { kind: 'fallback' };
  const tab = terminalTabId(instance, terminal);
  if (tab === null) return { kind: 'fallback' };
  for (const held of layoutTiles(holder.root).values()) if (held.panels.includes(tab)) return { kind: 'fallback' };
  return { kind: 'pin', tab };
}

export const ALREADY_OPEN = 'Already open in this layout';
export const UNPINNABLE = "This terminal can't be pinned: its ID is invalid or too long";

function onceOption(root: LayoutNode | null, tab: string): ChooserOption {
  const open = root !== null && [...layoutTiles(root).values()].some((tile) => tile.panels.includes(tab));
  return open ? { enabled: false, reason: ALREADY_OPEN } : { enabled: true };
}

/** The Tracker option: a layout tab holds the Tracker once. `root` is the shown layout tab's tree. */
export const trackerOption = (root: LayoutNode | null): ChooserOption => onceOption(root, TRACKER_TAB);

/** The Web option, on the same terms. */
export const webOption = (root: LayoutNode | null): ChooserOption => onceOption(root, WEB_TAB);

/** A row of the Herdr step's Existing terminals: a terminal of the space, and why it can't be picked. */
export interface ExistingTerminalRow {
  terminal: TerminalSummary;
  /** Null when a pick can pin it in the target tile. */
  reason: string | null;
}

/**
 * The space's terminals in the rail's order, for the Herdr step. `root` is the shown layout tab's
 * tree, null when the layout isn't live. A layout tab holds a terminal in one tile only, so a terminal a tile already pins is marked as open and can't be picked, as in a tab's
 * dropdown; one with no valid tab (no backend instance known, or an ID too long) can't be pinned.
 */
export function existingTerminalRows(
  spaceTerminals: readonly TerminalSummary[],
  root: LayoutNode | null,
  instance: string | null,
): ExistingTerminalRow[] {
  const held = new Set<string>();
  if (root !== null) for (const tile of layoutTiles(root).values()) for (const panel of tile.panels) held.add(panel);
  return spaceTerminals.map((terminal) => {
    const tab = instance === null ? null : terminalTabId(instance, terminal.id);
    const reason = tab === null ? UNPINNABLE : held.has(tab) ? ALREADY_OPEN : null;
    return { terminal, reason };
  });
}
