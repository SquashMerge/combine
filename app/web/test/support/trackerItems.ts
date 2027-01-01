import type { HostView, Question, TrackerItem } from '../../src/model/hosts';
import type { DecimalU64, TermId } from '../../src/model/ids';
import type { PanelRequest, PanelThread } from '../../src/model/panelThreads';
import { HOST_A, agent, host, space, terminal } from './snapshots';

export const MINUTE = 60_000;
/** A day after the epoch, so that every time of an item is after it. */
export const NOW = 1_440 * MINUTE;
export const WIDGETS = '/src/widgets';
export const AGENT = 'term-8' as TermId;
export const OWNER = { terminal: AGENT, app: 'codex', presence: 'here' } as const;

/** An item of the first host; its ID also orders it in its group. */
export function item(id: number, patch: Partial<TrackerItem> = {}): TrackerItem {
  return {
    id: String(id) as DecimalU64,
    space: WIDGETS,
    title: `Item ${id}`,
    status: 'waiting_on_operator',
    detail: null,
    links: [],
    owner: OWNER,
    writtenMs: NOW - 120 * MINUTE,
    checkedMs: NOW - 12 * MINUTE,
    statusMs: NOW - 120 * MINUTE + id,
    wait: '77' as DecimalU64,
    doneBy: null,
    postponedUntilMs: null,
    start: null,
    answer: null,
    answerTo: patch.answer === undefined || patch.answer === null ? null : patch.wait ?? ('77' as DecimalU64),
    startPress: patch.start?.requests[0]?.id ?? null,
    answerPress: patch.answer?.requests[0]?.id ?? null,
    ...patch,
  };
}

/** A question of the agent of the first host's space, as old as `item(number)` in its status. */
export function question(number: number, patch: Partial<Question> = {}): Question {
  return {
    space: WIDGETS,
    panel: 'notes',
    request: String(number) as DecimalU64,
    asking: 1,
    title: 'Release notes',
    text: `Question ${number}`,
    cut: false,
    askedMs: NOW - 120 * MINUTE + number,
    agent: OWNER,
    closed: false,
    ...patch,
  };
}

/** A Start of an item, as its request stands. */
export function startOf(patch: Partial<PanelRequest>, thread: Partial<PanelThread> = {}): PanelThread {
  const request: PanelRequest = {
    id: '1' as DecimalU64,
    origin: 'user',
    reached: false,
    phase: 'open',
    progress: null,
    messages: [{ from: 'user', text: 'Start it', atMs: NOW - MINUTE, queuedMs: NOW - MINUTE, delivery: 'queued' }],
    createdMs: NOW - MINUTE,
    updatedMs: NOW - MINUTE,
    anchor: null,
    ...patch,
  };
  return { agent: { terminal: AGENT, app: 'codex' }, hold: null, otherApp: null, requests: [request], drafts: [], ...thread };
}

/** The user's answer to an item, as far as it got. */
export const answerOf = (delivery: 'queued' | 'sending' | 'sent' | 'unsure', text = 'Five times', thread: Partial<PanelThread> = {}): PanelThread =>
  startOf({ messages: [{ from: 'user', text, atMs: NOW, queuedMs: NOW, delivery }] }, thread);

export const codex = terminal(AGENT, 'codex', 'codex', 'running', agent('idle'));

/** A connected host whose space `/src/widgets` has the agent's terminal, and `/src/other` none. */
export function trackerHost(tracker: TrackerItem[], patch: Partial<HostView> = {}): HostView {
  const spaces = [space(HOST_A, WIDGETS, [codex]), space(HOST_A, '/src/other')];
  return { ...host('mini', HOST_A, { kind: 'connected' }, spaces, { id: 'herdr-core', instance: 'core-a' }), tracker, ...patch };
}
