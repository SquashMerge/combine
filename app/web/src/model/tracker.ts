/**
 * The Tracker (#381): what the user's agents need from them, over every host, as rows to draw.
 * Nothing here draws or acts. An item's title is one safe line; its detail and links are an
 * agent's text, so a link's words are made here, from its address.
 */
import type { HostView, ItemLink, ItemStatus, Question, SpaceView, TerminalSummary, TrackerItem } from './hosts';
import { type DecimalU64, type HostId, type TermId, compareDecimalU64 } from './ids';
import { type PanelThread, type RequestView, appName, isUnfinished, lastAsked, requestView } from './panelThreads';
import { isPostponed, untilText } from './postpone';
import { agoText } from './records';
import { type SpaceKey, folderName, spaceKeyId } from './space';
import { type ActionSession, type ItemAction, type SentPress, actionSessionOf } from './terminalActions';
import { openableUrl } from './urls';

/** A group of the list: a status, or what the user has put off until later. */
export type GroupKey = ItemStatus | 'postponed';

/** Where and whose a row is, in words, each by itself. */
export interface About {
  space: string;
  host: string;
  agent: string;
  /** When the agent last wrote or checked it, or asked. */
  times: string;
  /** The newest of those, without "ago". */
  age: string;
}

/** The groups in the order they show. */
const GROUPS: readonly { status: GroupKey; label: string }[] = [
  { status: 'waiting_on_operator', label: 'Waiting for you' },
  { status: 'todo', label: 'To do' },
  { status: 'in_progress', label: 'In progress' },
  { status: 'blocked', label: 'Blocked' },
  { status: 'postponed', label: 'Postponed' },
  { status: 'done', label: 'Done' },
];

/** What a press on the line under a title shows; `none` is a line that can't be pressed. */
export type ItemPlace =
  | { kind: 'terminal'; space: SpaceKey; terminal: TermId }
  | { kind: 'space'; space: SpaceKey }
  | { kind: 'none'; reason: string };

/** A panel or a file of an item's space that a link leads to. */
export type PlaceInSpace =
  | { kind: 'panel'; space: SpaceKey; panel: string; name: string }
  | { kind: 'file'; space: SpaceKey; path: string };

/** A link: `text` for the button, `title` for its tooltip. Both are the app's words for where it leads. */
export interface ItemLinkView {
  text: string;
  title: string;
  to: { kind: 'page'; address: string } | PlaceInSpace;
  /** Why it can't be pressed. */
  off: string | null;
}

/** How the Start or the answer the user sent is doing. */
export interface StartView extends Pick<RequestView, 'label' | 'note' | 'spinner' | 'disabled'> {
  buttons: { action: ItemAction['type']; label: string }[];
}

export interface AnswerView extends StartView {
  /** The request that carries it: what Send again and Drop answer are for. */
  request: DecimalU64;
  /** The item waits for the user again, and this answers what it asked before. */
  earlier: boolean;
  /** What the user wrote. The host may have had no room for all of it: it then ends in `…`. */
  words: string;
  /** It waits, is being sent or was, and needs nothing from the user: its item doesn't count as waiting. */
  underway: boolean;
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
  about: About;
  /** The parts of the line under the title: the space, the host if there are several, the agent and the age. */
  line: string[];
  place: ItemPlace;
  links: ItemLinkView[];
  /** `Done by you` and the like, on a done item. */
  doneBy: string | null;
  /** `until Mon 9:00`, on an item that is put off now. */
  until: string | null;
  /** The Start button, on a to-do that wasn't started; `off` is why it can't be pressed. */
  start: { off: string | null } | null;
  /** Takes the Start button's place once it was pressed. */
  started: StartView | null;
  /** The answer box, on an item that waits for the user and has no answer on its way; `off` is why it can't be sent. */
  answer: { off: string | null } | null;
  /** Takes the box's place once an answer was sent. */
  answered: AnswerView | null;
}

/** A question an agent waits for the user with, on a panel (#503). */
export interface QuestionRow {
  key: string;
  hostId: HostId;
  question: Question;
  /** One line of it, for a row. */
  brief: string;
  session: ActionSession | null;
  answer: { off: string | null };
  /** Set while the host isn't connected: the row is dimmed, can't be pressed and doesn't count. */
  offline: string | null;
  about: About;
  place: ItemPlace;
  /** `Question on <panel>`, the space, the host when there are several, the agent and the age. */
  line: string[];
}

export type TrackerEntry = TrackerRow | QuestionRow;

export const isQuestion = (entry: TrackerEntry): entry is QuestionRow => 'question' in entry;

export const itemRows = (rows: readonly TrackerEntry[]): TrackerRow[] =>
  rows.filter((entry): entry is TrackerRow => !isQuestion(entry));

export interface TrackerGroup {
  status: GroupKey;
  label: string;
  /** Can be more than the rows, as a host sends only so many questions, or fewer, offline. */
  count: number;
  rows: TrackerEntry[];
}

/** Whether a host is there, and whether its newest lists are here whole. */
interface HostLists {
  name: string;
  live: boolean;
  items: boolean;
  questions: boolean;
}

export interface TrackerView {
  /** A line for each host whose newest list couldn't be sent: what shows of it is old. */
  unsent: { hostId: HostId | null; text: string }[];
  /** How many items wait for the user, on the hosts that are there: the Dock counts the same. */
  waiting: number;
  /** The same count for each space with any, by its ID. A question its host's list had no room for is in none. */
  waitingIn: ReadonlyMap<string, number>;
  /** What the absence of a row from a host's lists says. */
  lists: ReadonlyMap<HostId, HostLists>;
  /** Without the empty ones. */
  groups: TrackerGroup[];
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
function ownerView(listed: Listed, { owner }: Pick<TrackerItem, 'owner'>): { text: string; here: TerminalSummary | null } {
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

const SPACE_GONE = "This space isn't there any more";

/** Where the line leads: to the agent's terminal while it is listed, else to the item's space. */
function placeOf(listed: Listed, hostId: HostId, item: Pick<TrackerItem, 'owner' | 'space'>, offline: string | null): ItemPlace {
  if (offline !== null) return { kind: 'none', reason: offline };
  const found = listed.terminals.get(item.owner?.terminal);
  // A running terminal of an agent that is gone is another one's: a new backend gives IDs anew.
  if (found !== undefined && (item.owner?.presence !== 'gone' || found.terminal.state === 'exited')) {
    return { kind: 'terminal', space: found.space, terminal: found.terminal.id };
  }
  if (!listed.spaces.has(item.space)) return { kind: 'none', reason: SPACE_GONE };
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
  const text = number === undefined ? new URL(address).host : `${owner}/${repo}#${number}`;
  return { text, title: address, to: { kind: 'page', address }, off: null };
}

/**
 * A path as its button shows it, another for each path: a character that isn't seen, or turns the text
 * around, by its number, as is any space but a single one between words. A backslash is doubled.
 */
const pathText = (path: string): string =>
  path.replace(/[\p{Cf}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]|(?! )\p{Zs}|(?<=^| ) | (?=$)|\\/gu, (c) =>
    (c === '\\' ? '\\\\' : `\\u{${c.codePointAt(0)!.toString(16)}}`));

function itemLinkView(link: ItemLink, space: SpaceKey, off: string | null): ItemLinkView | null {
  if ('url' in link) return linkView(link.url);
  if ('file' in link) {
    const text = pathText(link.file);
    return { text, title: `Opens the file ${text}`, to: { kind: 'file', space, path: link.file }, off };
  }
  const { id, title } = link.panel;
  const name = title ?? id;
  return { text: `Panel: ${name}`, title: `Shows the panel ${id}`, to: { kind: 'panel', space, panel: id, name }, off };
}

/** What of the item an unfinished request is for, and how to send it again or drop it. */
interface Sent {
  thread: PanelThread | null;
  again: ItemAction['type'];
  drop: { action: ItemAction['type']; label: string };
}

/** What a Start or an answer names of its item, as the user sees it. */
export const asSeen = ({ owner, postponedUntilMs }: TrackerItem): { terminal: TermId; postponed_until_ms?: number } | null =>
  (owner === null ? null : { terminal: owner.terminal, ...(postponedUntilMs === null ? {} : { postponed_until_ms: postponedUntilMs }) });

/** The item's Start or answer, as the user sees it. */
export function sentPress(thread: PanelThread | null, press: DecimalU64 | null): SentPress | null {
  const request = thread?.requests[0];
  const message = request?.messages[0];
  if (request === undefined || message?.from !== 'user' || press === null) return null;
  return { request: request.id, press, delivery: message.delivery };
}

/** What a Start or an answer shows, from the words of a panel's request. No other agent can be chosen here. */
function sentView(
  host: HostView,
  listed: Listed,
  item: TrackerItem,
  { thread, again, drop }: Sent,
  off: string | null,
  actionsOff: string | null,
  nowMs: number,
  idleSince: IdleSince,
): StartView | null {
  const request = thread?.requests.filter(isUnfinished).at(-1);
  if (thread === null || request === undefined) return null;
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
      if (action === 'close') return [drop];
      return (action === 'send' || action === 'send_again') && off === null ? [{ action: again, label: 'Send again' }] : [];
    }),
  };
}

const bytesOf = (text: string): number => new TextEncoder().encode(text).length;
/** The host cuts an answer to 128 bytes at the least, and up to three less where a character would be split. */
const CUT_MIN_BYTES = 125;

/** Whether the host has the answer that was sent to it as `text`. Its list may have cut that. */
export const sameWords = ({ words }: AnswerView, text: string): boolean =>
  words === text || (words.endsWith('…') && bytesOf(words) >= CUT_MIN_BYTES && bytesOf(text) > bytesOf(words) && text.startsWith(words.slice(0, -1)));

const DROP_ANSWER = { action: 'drop_answer', label: 'Drop answer' } as const;
/** Why an answer that wasn't typed won't be without the user. */
const NOT_SENT: ReadonlySet<PanelThread['hold']> = new Set<PanelThread['hold']>(['no_agent', 'gone', 'other_program', 'old']);

/** How the user's answer stands. The host takes one that was sent away once the item waits again. */
function answerView(
  item: TrackerItem,
  actionsOff: string | null,
  view: (sent: Sent) => StartView | null,
): AnswerView | null {
  const thread = item.answer;
  const request = thread?.requests.at(-1);
  const words = request === undefined ? undefined : lastAsked(request);
  if (thread === null || request === undefined || words?.from !== 'user') return null;
  if (item.status === 'todo' || item.status === 'done') return null;
  const { text, delivery } = words;
  const about = { request: request.id, earlier: item.status === 'waiting_on_operator' && item.answerTo !== item.wait, words: text };
  if (delivery === 'sent') {
    const label = `Sent to ${appName(thread.agent, 'the agent')}`;
    return { label, note: actionsOff, spinner: false, disabled: actionsOff !== null, buttons: [], ...about, underway: true };
  }
  const stands = view({ thread, again: 'send_answer_again', drop: DROP_ANSWER });
  if (stands === null) return null;
  const queued = delivery === 'queued';
  const dropped = stands.buttons.some(({ action }) => action === 'drop_answer');
  return {
    ...stands,
    // A request being sent has no button to drop it; an answer that isn't typed yet can always be.
    buttons: queued && !dropped ? [...stands.buttons, DROP_ANSWER] : stands.buttons,
    ...about,
    underway: delivery === 'sending' || (queued && !NOT_SENT.has(thread.hold) && thread.otherApp === null),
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
  const postponed = isPostponed(item, nowMs);
  const sent = (what: Sent) => sentView(host, listed, item, what, off, actionsOff, nowMs, idleSince);
  // The daemon keeps a postponed item's Start or answer only once it was typed: it is told, not sent again.
  const told = <View extends StartView>(view: View | null): View | null => (view === null || !postponed ? view
    : { ...view, buttons: view.buttons.filter(({ action }) => action === 'drop_start' || action === 'drop_answer') });
  const started = item.status !== 'todo' ? null
    : told(sent({ thread: item.start, again: 'start_again', drop: { action: 'drop_start', label: 'Drop request' } }));
  const answered = told(answerView(item, actionsOff, sent));
  const space = listed.spaces.get(item.space)?.name ?? folderName(item.space);
  const spaceOff = listed.spaces.has(item.space) ? null : SPACE_GONE;
  const age = agoText(item.checkedMs, nowMs);
  return {
    key: `${hostId}:${item.id}`,
    hostId,
    item,
    session,
    actionsOff,
    offline,
    about: { space, host: host.name, agent: agent.text, times: `Written ${agoText(item.writtenMs, nowMs)}, checked ${age}`, age: bare(age) },
    line: [space, ...(several ? [host.name] : []), agent.text, bare(age)],
    place: placeOf(listed, hostId, item, offline),
    links: item.links.flatMap((link) => itemLinkView(link, { hostId, path: item.space }, offline ?? spaceOff) ?? []),
    doneBy: doneByText(item),
    until: postponed ? untilText(item.postponedUntilMs!, nowMs) : null,
    start: item.status === 'todo' && started === null && !postponed ? { off } : null,
    started,
    answer: item.status === 'waiting_on_operator' && answered === null && !postponed ? { off } : null,
    answered,
  };
}

const bare = (ago: string): string => ago.replace(/ ago$/, '');

export const questionKey = (hostId: HostId, { space, panel, request }: Question): string =>
  JSON.stringify([hostId, space, panel, request]);

/** The most characters a row, its tooltip and its name for a screen reader have of a question. */
const BRIEF = 300;
function briefOf(text: string): string {
  const line = text.replace(/\s+/g, ' ').trim();
  const start = [...line.slice(0, 2 * BRIEF)].slice(0, BRIEF).join('');
  return start === line ? line : `${start}…`;
}

function questionRow(host: HostView, listed: Listed, hostId: HostId, question: Question, several: boolean, nowMs: number): QuestionRow {
  const space = listed.spaces.get(question.space)?.name ?? folderName(question.space);
  const session = actionSessionOf(host);
  const offline = session === null ? `${host.name} is offline` : null;
  const owner = ownerView(listed, { owner: question.agent });
  const agent = owner.text;
  const asked = agoText(question.askedMs, nowMs);
  return {
    key: questionKey(hostId, question),
    hostId,
    question,
    brief: briefOf(question.text),
    session,
    answer: { off: startOff(offline, owner, appName(question.agent)) },
    offline,
    about: { space, host: host.name, agent, times: `Asked ${asked}`, age: bare(asked) },
    place: placeOf(listed, hostId, { owner: question.agent, space: question.space }, offline),
    line: [
      `Question on ${question.title ?? question.panel}`,
      space,
      ...(several ? [host.name] : []),
      agent,
      bare(asked),
    ],
  };
}

/** Since when it waits, or has its status. */
export const sinceMs = (entry: TrackerEntry): number => (isQuestion(entry) ? entry.question.askedMs : entry.item.statusMs);

/** What an entry asks now, as an answer to it names that: another each time its agent asks anew. */
export const askedNow = (entry: TrackerEntry): string | null =>
  (isQuestion(entry) ? String(entry.question.asking) : entry.item.wait);

const idOf = (entry: TrackerEntry): DecimalU64 => (isQuestion(entry) ? entry.question.request : entry.item.id);

/** The order of one host's rows in a group. */
const inOrder = (a: TrackerEntry, b: TrackerEntry): number =>
  sinceMs(a) - sinceMs(b) || Number(isQuestion(a)) - Number(isQuestion(b)) || compareDecimalU64(idOf(a), idOf(b));

export const groupOf = (entry: TrackerEntry): GroupKey =>
  isQuestion(entry) ? 'waiting_on_operator' : entry.until === null ? entry.item.status : 'postponed';

export const spaceOf = (entry: TrackerEntry): SpaceKey =>
  ({ hostId: entry.hostId, path: isQuestion(entry) ? entry.question.space : entry.item.space });
export const groupLabel = (status: GroupKey): string => GROUPS.find((group) => group.status === status)!.label;

/** Whether it counts as waiting for the user. */
const waits = (row: TrackerEntry): boolean =>
  row.offline === null && groupOf(row) === 'waiting_on_operator' && (isQuestion(row) || row.answered?.underway !== true);

/** What of these waits for the user, by space: the one rule for the header's number and for the spaces' own. */
function waitingBySpace(rows: readonly TrackerEntry[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const row of rows) {
    if (!waits(row)) continue;
    const id = spaceKeyId(spaceOf(row));
    counts.set(id, (counts.get(id) ?? 0) + 1);
  }
  return counts;
}

/** What waits for the user in a space, as its number counts it, what has waited longest first. */
export function waitingRows({ groups }: TrackerView, space: SpaceKey): TrackerEntry[] {
  const id = spaceKeyId(space);
  const rows = groups.find(({ status }) => status === 'waiting_on_operator')?.rows ?? [];
  return rows.filter((row) => waits(row) && spaceKeyId(spaceOf(row)) === id);
}

/** Where an entry is among what waits, and what is before and after it. */
export interface TrackerSteps {
  position: string;
  previous: TrackerEntry | null;
  next: TrackerEntry | null;
}

/** `shown` is the one shown, as it waited last: once it doesn't any more, its neighbours are still those of its place. */
export function stepsAt(waiting: readonly TrackerEntry[], shown: TrackerEntry): TrackerSteps {
  const at = waiting.findIndex((row) => row.key === shown.key);
  const next = at === -1 ? waiting.filter((row) => inOrder(row, shown) < 0).length : at + 1;
  return {
    position: at !== -1 ? `${at + 1} of ${waiting.length}` : waiting.length === 0 ? 'Nothing else waiting' : `${waiting.length} more waiting`,
    previous: waiting[(at === -1 ? next : at) - 1] ?? null,
    next: waiting[next] ?? null,
  };
}

/**
 * Every host's items in their groups, with the questions among those waiting for the user. In a group the one that has had its status longest comes
 * first, so a new one goes to the end and no row moves under the pointer.
 */
export function trackerView(
  hosts: readonly HostView[],
  nowMs: number,
  idleSince: IdleSince = () => undefined,
): TrackerView {
  const several = hosts.length > 1;
  const rows = hosts.flatMap((host): TrackerEntry[] => {
    const { hostId } = host;
    if (hostId === null) return [];
    const items = host.tracker ?? [];
    const questions = host.questions ?? [];
    if (items.length === 0 && questions.length === 0) return [];
    const listed = listedOf(host);
    const own = items.map((item) => rowOf(host, listed, hostId, item, several, nowMs, idleSince));
    return [...own, ...questions.map((question) => questionRow(host, listed, hostId, question, several, nowMs))].sort(inOrder);
  });
  // The sort is stable: equal times stay in the order of hosts, then of `inOrder`.
  rows.sort((a, b) => sinceMs(a) - sinceMs(b));
  const unlisted = hosts.reduce((sum, host) => (actionSessionOf(host) === null ? sum
    : sum + Math.max(0, (host.questionsTotal ?? 0) - (host.questions?.length ?? 0))), 0);
  const groups = GROUPS.map((group) => {
    const own = rows.filter((row) => groupOf(row) === group.status);
    const more = group.status === 'waiting_on_operator' ? unlisted : 0;
    return { ...group, count: countOf(own) + more, rows: own };
  });
  const waitingIn = waitingBySpace(rows);
  return {
    unsent: hosts.filter((host) => host.trackerUnsent === true).map(unsentText),
    waiting: [...waitingIn.values()].reduce((sum, count) => sum + count, unlisted),
    waitingIn,
    lists: new Map(hosts.flatMap((host) => (host.hostId === null ? [] : [[host.hostId, {
      name: host.name,
      live: actionSessionOf(host) !== null,
      items: host.trackerUnsent !== true,
      questions: (host.questionsTotal ?? 0) <= (host.questions?.length ?? 0),
    }]]))),
    // A number with no row to it still shows, as the Dock counts it.
    groups: groups.filter((group) => group.rows.length > 0 || group.count > 0),
  };
}

/** The items of an offline host stay in their group's number; its questions don't, nor does an item with an answer on its way. */
const countOf = (rows: readonly TrackerEntry[]): number => rows.filter((row) => (isQuestion(row) ? row.offline === null
  : groupOf(row) !== 'waiting_on_operator' || row.answered?.underway !== true)).length;

const UNSENT = "The newest list couldn't be sent, so this may be old";

const unsentText = ({ hostId, name, tracker = [] }: HostView): TrackerView['unsent'][number] => ({
  hostId,
  text: tracker.length === 0 ? `The list of ${name} couldn't be sent.` : `The newest list of ${name} couldn't be sent, so what shows may be old.`,
});

/** Whether a row that isn't listed has gone: only where its host is there and sent all it has. */
export function isGone({ lists }: TrackerView, row: TrackerEntry): boolean {
  const list = lists.get(row.hostId);
  return list?.live === true && (isQuestion(row) ? list.questions : list.items);
}

/** What a question says once the user has answered it here. */
export const ANSWERED = 'You answered this question. Its panel shows how the answer stands.';

/** Why a row that was listed isn't any more. */
export function missingText({ lists }: TrackerView, row: TrackerEntry): string {
  const list = lists.get(row.hostId);
  if (list === undefined || !list.live) return `${list?.name ?? row.about.host} is offline. This is how it was.`;
  if (isQuestion(row)) {
    return list.questions ? "This question doesn't wait for an answer any more."
      : `${list.name} has more questions than it can list, so this one isn't shown now. It may still wait for you.`;
  }
  return list.items ? "This item isn't in the Tracker any more."
    : `The newest list of ${list.name} couldn't be sent, so this item isn't shown now. It may still be open.`;
}

/** What the Tracker in a tile lists: everything, or what belongs to the space or the agent selected. */
export type TrackerFilter = 'all' | 'space' | 'agent';

/** What is selected in the window; `agent` is the space's active terminal. */
export interface TrackerSelection {
  space: SpaceKey | null;
  agent: TermId | null;
}

/** The view with only the filter's rows; with no space, none. `waiting` stays: the filter doesn't change what waits. */
export function filterTracker(view: TrackerView, filter: TrackerFilter, { space, agent }: TrackerSelection): TrackerView {
  if (filter === 'all') return view;
  if (space === null) return { ...view, unsent: [], groups: [] };
  const shown = (row: TrackerEntry): boolean => {
    const { hostId } = row;
    const [path, owner] = isQuestion(row) ? [row.question.space, row.question.agent] : [row.item.space, row.item.owner];
    if (hostId !== space.hostId) return false;
    if (filter === 'space') return path === space.path;
    // A terminal ID of an agent that is gone may be another program's by now.
    return owner !== null && owner.terminal === agent && (owner.presence === 'here' || owner.presence === 'moved');
  };
  const groups = view.groups.map((group) => {
    const rows = group.rows.filter(shown);
    return { ...group, count: countOf(rows), rows };
  });
  return {
    ...view,
    unsent: view.unsent.filter(({ hostId }) => hostId === space.hostId),
    groups: groups.filter((group) => group.rows.length > 0),
  };
}

/** What the Tracker in a tile says when it lists nothing. */
export function emptyText(filter: TrackerFilter, agent: TerminalSummary | null): string {
  if (filter === 'space') return 'Nothing from the agents of this space.';
  if (filter === 'all') {
    return 'Nothing yet. When an agent asks you for a decision, a review or an answer on a panel, or suggests work, it shows here.';
  }
  if (agent === null || agent.agent === null || agent.state === 'exited') {
    return 'No agent is selected. Click the terminal of one in the rail.';
  }
  return `Nothing from ${agent.name}.`;
}

/** What waits and says its space: a question that its host had no room to list may be of any. */
export const listedWaiting = ({ waitingIn }: TrackerView): number =>
  [...waitingIn.values()].reduce((sum, count) => sum + count, 0);

/** What the rail says when nothing is of the selected space and something waits in others. */
export const elsewhereText = (waiting: number): string => `Nothing here. ${waiting} waiting in others`;

/** What a screen reader is told when the number changes. */
export const waitingText = (waiting: number): string => `Tracker: ${waiting} waiting for you`;
