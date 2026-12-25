/**
 * The Tracker (#381): what the user's agents need from them, over every host, as rows to draw.
 * Nothing here draws or acts. An item's title is one safe line; its detail and links are an
 * agent's text, so a link's words are made here, from its address.
 */
import type { HostView, ItemStatus, SpaceView, TerminalSummary, TrackerItem } from './hosts';
import { type HostId, type TermId, compareDecimalU64 } from './ids';
import { type RequestView, appName, isUnfinished, requestView } from './panelThreads';
import { agoText } from './records';
import { type SpaceKey, folderName } from './space';
import { type ActionSession, actionSessionOf } from './terminalActions';
import { openableUrl } from './urls';

/** The groups in the order they show. */
const GROUPS: readonly { status: ItemStatus; label: string }[] = [
  { status: 'waiting_on_operator', label: 'Waiting for you' },
  { status: 'todo', label: 'To do' },
  { status: 'in_progress', label: 'In progress' },
  { status: 'blocked', label: 'Blocked' },
  { status: 'done', label: 'Done' },
];

/** What a press on the line under a title shows; `none` is a line that can't be pressed. */
export type ItemPlace =
  | { kind: 'terminal'; space: SpaceKey; terminal: TermId }
  | { kind: 'space'; space: SpaceKey }
  | { kind: 'none'; reason: string };

/** A link: `text` for the button, `address` for its tooltip and to open. */
export interface ItemLinkView {
  text: string;
  address: string;
}

/** How the Start the user pressed is doing. */
export interface StartView extends Pick<RequestView, 'label' | 'note' | 'spinner' | 'disabled'> {
  buttons: { action: 'start' | 'drop_start'; label: string }[];
}

export interface TrackerRow {
  /** Unlike the item's ID, unique over all hosts. */
  key: string;
  hostId: HostId;
  item: TrackerItem;
  /** The session to act in. Without one every action is off, and `actionsOff` says why. */
  session: ActionSession | null;
  actionsOff: string | null;
  offline: string | null;
  /** The parts of the line under the title: the space, the host if there are several, the agent and the age. */
  line: string[];
  times: string;
  place: ItemPlace;
  links: ItemLinkView[];
  /** `Done by you` and the like, on a done item. */
  doneBy: string | null;
  /** The Start button, on a to-do that wasn't started; `off` is why it can't be pressed. */
  start: { off: string | null } | null;
  /** Takes the Start button's place once it was pressed. */
  started: StartView | null;
}

export interface TrackerView {
  /** A line for each host whose newest list couldn't be sent: what shows of it is old. */
  unsent: { hostId: HostId | null; text: string }[];
  /** How many items wait for the user, on the hosts that are there: the Dock counts the same. */
  waiting: number;
  /** Without the empty ones. */
  groups: { status: ItemStatus; label: string; rows: TrackerRow[] }[];
}

/** Since when a terminal's agent is idle for this item's Start, as the app saw it; `undefined` if it isn't. */
export type IdleSince = (host: HostView, terminal: TermId, item: TrackerItem) => number | undefined;

/** A host's spaces and terminals by name, so that not each of its many items looks through them all. */
interface Listed {
  spaces: ReadonlyMap<string, SpaceView>;
  terminals: ReadonlyMap<TermId | undefined, { space: SpaceKey; terminal: TerminalSummary }>;
}

function listedOf(host: HostView): Listed {
  const spaces = new Map<string, SpaceView>();
  const terminals = new Map<TermId | undefined, { space: SpaceKey; terminal: TerminalSummary }>();
  for (const space of host.spaces) {
    if (!spaces.has(space.key.path)) spaces.set(space.key.path, space);
    for (const terminal of space.terminals) {
      if (!terminals.has(terminal.id)) terminals.set(terminal.id, { space: space.key, terminal });
    }
  }
  return { spaces, terminals };
}

const STATE_WORDS = {
  working: 'working',
  idle: 'idle',
  done: 'idle',
  blocked: 'waiting in its terminal',
  error: 'reports an error',
  unknown: 'status unknown',
} as const;

/** The item's agent in words, and whether it is there to be told something. */
function ownerView(listed: Listed, { owner }: TrackerItem): { text: string; here: TerminalSummary | null } {
  if (owner === null) return { text: 'agent unknown', here: null };
  const name = appName(owner);
  const gone = { text: `${name} is gone`, here: null };
  switch (owner.presence) {
    case 'here': {
      const terminal = listed.terminals.get(owner.terminal)?.terminal;
      if (terminal === undefined || terminal.state === 'exited') return gone;
      return { text: `${name}, ${STATE_WORDS[terminal.agent?.state ?? 'unknown']}`, here: terminal };
    }
    case 'moved':
      return { text: `${name} moved to another space`, here: null };
    case 'other_program':
      return { text: `${name} is gone; another program runs there`, here: null };
    case 'gone':
      return gone;
  }
}

/** Why the item's agent can't be told to start now, or `null` when it can. */
function startOff(actionsOff: string | null, agent: ReturnType<typeof ownerView>, name: string): string | null {
  if (actionsOff !== null) return actionsOff;
  if (agent.here === null) return agent.text;
  if (agent.here.agent === null) return `${name} reports no status`;
  return agent.here.promptRefusal;
}

/** Where the line leads: to the agent's terminal while it is listed, else to the item's space. */
function placeOf(listed: Listed, hostId: HostId, item: TrackerItem, offline: string | null): ItemPlace {
  if (offline !== null) return { kind: 'none', reason: offline };
  const found = listed.terminals.get(item.owner?.terminal);
  // A running terminal of an agent that is gone is another one's: a new backend gives IDs anew.
  if (found !== undefined && (item.owner?.presence !== 'gone' || found.terminal.state === 'exited')) {
    return { kind: 'terminal', space: found.space, terminal: found.terminal.id };
  }
  if (!listed.spaces.has(item.space)) return { kind: 'none', reason: "This space isn't there any more" };
  return { kind: 'space', space: { hostId, path: item.space } };
}

const GITHUB_ITEM = /^https:\/\/github\.com\/([A-Za-z0-9-]+)\/([A-Za-z0-9._-]+)\/(?:pull|issues)\/([1-9][0-9]*)$/;

/**
 * A link that says where it goes, whatever the agent typed: the address is as the browser reads
 * it, with other alphabets in the host as punycode and direction marks escaped. `null` for what
 * isn't a web address.
 */
export function linkView(url: string): ItemLinkView | null {
  const address = openableUrl(url);
  if (address === null) return null;
  const [, owner, repo, number] = (address === url && GITHUB_ITEM.exec(address)) || [];
  return { text: number === undefined ? new URL(address).host : `${owner}/${repo}#${number}`, address };
}

/** What a Start shows, from the words of a panel's request. No other agent can be chosen here. */
function startedView(
  host: HostView,
  listed: Listed,
  item: TrackerItem,
  off: string | null,
  actionsOff: string | null,
  nowMs: number,
  idleSince: IdleSince,
): StartView | null {
  const thread = item.start;
  const request = thread?.requests.filter(isUnfinished).at(-1);
  if (item.status !== 'todo' || thread === null || request === undefined) return null;
  // An agent that left the space, or whose terminal ID a new backend may have given away, is no longer there.
  const left = item.owner?.presence === 'gone' || item.owner?.presence === 'moved';
  const there = left ? [] : (listed.spaces.get(item.space)?.terminals ?? []);
  const terminals = there.map((terminal) => {
    const since = idleSince(host, terminal.id, item);
    return since === undefined ? terminal : { ...terminal, idleSinceMs: since };
  });
  const { label, note, spinner, disabled, buttons } = requestView(request, thread, terminals, nowMs, actionsOff);
  return {
    label,
    note: note?.replace(/ Choose another agent\.$/, '') ?? null,
    spinner,
    disabled,
    buttons: buttons.flatMap(({ action }): StartView['buttons'] => {
      if (action === 'close') return [{ action: 'drop_start', label: 'Drop request' }];
      const again = (action === 'send' || action === 'send_again') && off === null;
      return again ? [{ action: 'start', label: 'Send again' }] : [];
    }),
  };
}

/** Any agent of the space may finish an item, so the owner isn't named. */
const doneByText = ({ status, doneBy }: TrackerItem): string | null =>
  status !== 'done' ? null : doneBy === 'user' ? 'Done by you' : 'Done by an agent';

function rowOf(host: HostView, listed: Listed, hostId: HostId, item: TrackerItem, several: boolean, nowMs: number, idleSince: IdleSince): TrackerRow {
  const live = actionSessionOf(host);
  const offline = live === null ? `${host.name} is offline` : null;
  // An old list may name an item or an agent as it no longer is.
  const actionsOff = offline ?? (host.trackerUnsent === true ? UNSENT : null);
  const session = actionsOff === null ? live : null;
  const agent = ownerView(listed, item);
  const off = startOff(actionsOff, agent, appName(item.owner));
  const started = startedView(host, listed, item, off, actionsOff, nowMs, idleSince);
  const space = listed.spaces.get(item.space)?.name ?? folderName(item.space);
  const age = agoText(item.checkedMs, nowMs);
  return {
    key: `${hostId}:${item.id}`,
    hostId,
    item,
    session,
    actionsOff,
    offline,
    line: [space, ...(several ? [host.name] : []), agent.text, age.replace(/ ago$/, '')],
    times: `Written ${agoText(item.writtenMs, nowMs)}, checked ${age}`,
    place: placeOf(listed, hostId, item, offline),
    links: item.links.flatMap(({ url }) => linkView(url) ?? []),
    doneBy: doneByText(item),
    start: item.status === 'todo' && started === null ? { off } : null,
    started,
  };
}

/**
 * Every host's items in their groups. In a group the one that has had its status longest comes
 * first, so a new one goes to the end and no row moves under the pointer.
 */
export function trackerView(
  hosts: readonly HostView[],
  nowMs: number,
  idleSince: IdleSince = () => undefined,
): TrackerView {
  const several = hosts.length > 1;
  const rows = hosts.flatMap((host) => {
    const { hostId } = host;
    if (hostId === null) return [];
    const items = host.tracker ?? [];
    if (items.length === 0) return [];
    const listed = listedOf(host);
    const own = items.map((item) => rowOf(host, listed, hostId, item, several, nowMs, idleSince));
    return own.sort((a, b) => compareDecimalU64(a.item.id, b.item.id));
  });
  // The sort is stable: equal times stay in the order of hosts, then of IDs.
  rows.sort((a, b) => a.item.statusMs - b.item.statusMs);
  const groups = GROUPS.map((group) => ({ ...group, rows: rows.filter((row) => row.item.status === group.status) }));
  return {
    unsent: hosts.filter((host) => host.trackerUnsent === true).map(unsentText),
    waiting: rows.filter((row) => row.offline === null && row.item.status === 'waiting_on_operator').length,
    groups: groups.filter((group) => group.rows.length > 0),
  };
}

const UNSENT = "The newest list couldn't be sent, so this may be old";

const unsentText = ({ hostId, name, tracker = [] }: HostView): TrackerView['unsent'][number] => ({
  hostId,
  text: tracker.length === 0 ? `The list of ${name} couldn't be sent.` : `The newest list of ${name} couldn't be sent, so what shows may be old.`,
});

/** What the Tracker in a tile lists: everything, or what belongs to the space or the agent selected. */
export type TrackerFilter = 'all' | 'space' | 'agent';

/** What is selected in the window; `agent` is the space's active terminal. */
export interface TrackerSelection {
  space: SpaceKey;
  agent: TermId | null;
}

/** The view with only the filter's rows. `waiting` stays: the filter doesn't change what waits. */
export function filterTracker(view: TrackerView, filter: TrackerFilter, { space, agent }: TrackerSelection): TrackerView {
  if (filter === 'all') return view;
  const shown = ({ hostId, item: { space: path, owner } }: TrackerRow): boolean => {
    if (hostId !== space.hostId) return false;
    if (filter === 'space') return path === space.path;
    // A terminal ID of an agent that is gone may be another program's by now.
    return owner !== null && owner.terminal === agent && (owner.presence === 'here' || owner.presence === 'moved');
  };
  const groups = view.groups.map((group) => ({ ...group, rows: group.rows.filter(shown) }));
  return {
    ...view,
    unsent: view.unsent.filter(({ hostId }) => hostId === space.hostId),
    groups: groups.filter((group) => group.rows.length > 0),
  };
}

/** What the Tracker in a tile says when it lists nothing. */
export function emptyText(filter: TrackerFilter, agent: TerminalSummary | null): string {
  if (filter === 'space') return 'Nothing from the agents of this space.';
  if (filter === 'all') return 'Nothing yet. What your agents need from you shows here.';
  if (agent === null || agent.agent === null || agent.state === 'exited') {
    return 'No agent is selected. Click the terminal of one in the rail.';
  }
  return `Nothing from ${agent.name}.`;
}

/** What a screen reader is told when the number changes. */
export const waitingText = (waiting: number): string => `Tracker: ${waiting} waiting for you`;
