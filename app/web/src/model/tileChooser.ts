import type { TerminalSummary } from './hosts';
import type { TermId } from './ids';
import { type LayoutSnapshot, layoutTiles } from './layout';
import type { LastAgent } from './lastAgent';
import type { SpacePlugins } from './panels';
import { pickerGroups } from './pluginPicker';
import { type ActionSession, sameSession } from './terminalActions';
import { terminalTabId } from './terminalTabs';

export const NO_PLUGINS = 'No plugins installed';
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

/** Disabled only once the listing has arrived and holds no panel type. */
export function pluginOption(listing: SpacePlugins | null): ChooserOption {
  return listing !== null && pickerGroups(listing).length === 0
    ? { enabled: false, reason: NO_PLUGINS }
    : { enabled: true };
}

export function herdrOption(hasSpawnPort: boolean): ChooserOption {
  return hasSpawnPort ? { enabled: true } : { enabled: false, reason: NO_SPAWN };
}

/**
 * The Describe option. Its reasons apply in order: no way to send a prompt, no live agent terminal
 * in the space, no remembered agent. The label is the terminal's name, with the host's when
 * more than one host is configured.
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
  const label = hostCount > 1 ? `${terminal.name} on ${hostName}` : terminal.name;
  return { enabled: true, agent: terminal, session, label };
}

type Recipient = Extract<DescribeOption, { enabled: true }>;

/** The same agent on the same backend session: Send may go to `b` when the dialog shows `a`. */
export function sameRecipient(a: Recipient, b: Recipient): boolean {
  return a.agent.id === b.agent.id && sameSession(a.session, b.session);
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
 * holds the tile, the backend instance is known and the terminal has a valid tab that no tile holds.
 */
export function pinTarget(
  layout: LayoutSnapshot | null,
  tile: string,
  instance: string | null,
  terminal: TermId,
): PinTarget {
  if (layout === null || layout.readOnly || instance === null) return { kind: 'fallback' };
  const tiles = layoutTiles(layout.root);
  if (!tiles.has(tile)) return { kind: 'fallback' };
  const tab = terminalTabId(instance, terminal);
  if (tab === null) return { kind: 'fallback' };
  for (const held of tiles.values()) if (held.panels.includes(tab)) return { kind: 'fallback' };
  return { kind: 'pin', tab };
}
