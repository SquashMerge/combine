/**
 * A panel's request thread (#378): one line that says how the request that needs the user most
 * stands, the list behind it and the box that asks. Nothing here opens or takes the focus but by
 * the user's click. What the user and the agent wrote is drawn as plain text, never as markup.
 */
import {
  Fragment,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import type { DecimalU64, TermId } from '../model/ids';
import {
  type CommentBox,
  type CommentAnchor,
  type CommentPlace,
  EMPTY_THREAD_ENTRY,
  type PanelDraft,
  IDLE_UNANSWERED_MS,
  REQUEST_MAX_BYTES,
  type PanelRequest,
  type PanelThread,
  type PanelThreads,
  type RequestView,
  type RowChoice,
  type ThreadButton,
  type ThreadChoice,
  type ThreadEntry,
  type ThreadSpace,
  type ThreadTerminal,
  appName,
  draftOf,
  isUnfinished,
  aboutLabel,
  ADDRESS_TEXT,
  commentLabel,
  linesLabel,
  requestAbout,
  requestView,
  subjectLabel,
  subjectOf,
  unquotable,
  waitingRequests,
} from '../model/panelThreads';
import type { SpaceKey } from '../model/space';
import type { Undone } from '../model/webPage';
import { DiffQuote } from '../renderers/view/DiffComment';
import { focusPicked } from '../renderers/view/diffPick';
import { fillsNow, focusFilled, useFilledBox } from './filledBox';
import type { PageAbout } from './webPages';

/** A panel's entry, redrawing the caller when it changes. */
export function useThreadEntry(
  threads: PanelThreads | undefined,
  space: SpaceKey | null,
  panel: string | null,
): ThreadEntry {
  const read = useCallback(
    () => (threads === undefined || space === null || panel === null ? EMPTY_THREAD_ENTRY : threads.store.entry(space, panel)),
    [panel, space, threads],
  );
  return useSyncExternalStore(threads?.store.subscribe ?? subscribeToNothing, read);
}

const subscribeToNothing = (): (() => void) => () => undefined;

/** Why buttons are off while the host is connected but its terminal list isn't live yet. */
const NOT_LIVE = 'Reconnecting';

/** The select's value for a picked agent that isn't there, and for the entry that names none. */
const CHOOSE = '?';
const NONE = '';

const bytes = (text: string): number => new TextEncoder().encode(text).length;

/** Where a panel's pick starts: the bound agent, else the last-focused one, else none. */
export function startingChoice(thread: PanelThread | null, space: ThreadSpace): ThreadChoice {
  const { instance } = space;
  const bound = thread?.agent?.terminal ?? null;
  // Another program where the agent was: no other one is offered in its place, the user picks.
  if (thread !== null && thread.otherApp !== null && bound !== null) return { terminal: bound, seen: null, instance };
  const there = (wanted: TermId | null) => space.agents.find((agent) => agent.id === wanted)?.id;
  return { terminal: there(bound) ?? there(space.lastAgent) ?? null, seen: null, instance };
}

/** The picked terminal if it can still be sent to, `null` for none, `undefined` if it has gone. */
export function picked(
  choice: ThreadChoice | null, space: ThreadSpace, thread: PanelThread | null,
): TermId | null | undefined {
  if (choice === null || choice.terminal === null) return null;
  // Picked before the user was told of the program that runs there now.
  if (thread !== null && thread.otherApp !== null && choice.terminal === thread.agent?.terminal
    && choice.seen !== thread.otherApp) return undefined;
  const there = choice.instance === space.instance && space.agents.some((agent) => agent.id === choice.terminal);
  return there ? choice.terminal : undefined;
}

/** Whether the key is part of an IME composition; WebKit says so only with 229 once it has ended. */
export const composing = (event: KeyboardEvent): boolean => event.nativeEvent.isComposing || event.keyCode === 229;

/**
 * Where the focus goes when what had it, in the thread inside `root`, leaves: the button that opens
 * the box, else the thread's Show button, else the tile's shown tab.
 */
export function focusFallback(root: Element | null): void {
  const target = root?.querySelector<HTMLElement>('[data-ask]:not(:disabled)')
    ?? root?.querySelector<HTMLElement>('.request-line button[aria-expanded]')
    ?? root?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
  target?.focus();
}

export const ownerOf = (element: Element): Element | null => element.closest('.tile, .records-modal');

/** Redraws when an idle agent next reaches the age that leaves a request unanswered, and counts how often it has. */
export function useUnansweredTick(terminals: readonly Pick<ThreadTerminal, 'idleSinceMs'>[]): number {
  const [ticks, tick] = useReducer((count: number) => count + 1, 0);
  const due = terminals
    .flatMap((terminal) => (terminal.idleSinceMs === undefined ? [] : [terminal.idleSinceMs + IDLE_UNANSWERED_MS]))
    .filter((at) => at > Date.now());
  const next = due.length === 0 ? null : Math.min(...due);
  useEffect(() => {
    if (next === null) return;
    const timer = setTimeout(tick, Math.max(0, next - Date.now()));
    return () => clearTimeout(timer);
  }, [next, ticks]);
  return ticks;
}

/** The space's terminals, an idle one's time counted for each request from the later of its turning idle and that request's last change. */
export const terminalsFor = (space: ThreadSpace, entry: Pick<ThreadEntry, 'changed'>, request: DecimalU64): ThreadTerminal[] =>
  space.terminals.map((terminal) => (terminal.idleSinceMs === undefined ? terminal
    : { ...terminal, idleSinceMs: Math.max(terminal.idleSinceMs, entry.changed[request]?.at ?? 0) }));

interface AskProps {
  threads: PanelThreads;
  space: SpaceKey;
  panel: string;
}

/** A box on a comment saves it first, and stays where it is if that isn't possible. */
export function openBox(threads: PanelThreads, space: SpaceKey, panel: string, replyTo: DecimalU64 | null = null): void {
  const offered = threads.space(space);
  const open = () => threads.store.open(space, panel, startingChoice(threads.store.entry(space, panel).thread, offered), replyTo);
  if (threads.store.entry(space, panel).comment === null) open();
  else threads.store.leave(space, panel, offered.session, open);
}

/** A plugin's page puts what the user may ask about in the box, where only they send it. */
export function fillBox(threads: PanelThreads, space: SpaceKey, panel: string, about: PageAbout): Undone | null {
  const text = requestAbout(about);
  if (text === null) return { why: 'refused', text: 'The label has nothing to read.' };
  const problem = threads.store.prefill(space, panel, startingChoice(threads.store.entry(space, panel).thread, threads.space(space)), text);
  if (problem !== null) return { why: 'busy', text: problem };
  fillsNow();
  return null;
}

/** The tile bar's button that opens the box. */
export function AskButton({ threads, space, panel, disabledTitle }: AskProps & { disabledTitle?: string | undefined }) {
  const { open } = useThreadEntry(threads, space, panel);
  return (
    <button
      type="button"
      data-ask=""
      data-testid="panel-ask"
      aria-label="Ask about this panel"
      aria-expanded={open}
      title={disabledTitle ?? 'Ask about this panel'}
      disabled={disabledTitle !== undefined}
      onClick={() => openBox(threads, space, panel)}
    >
      <svg aria-hidden="true" focusable="false" width="14" height="14" viewBox="0 0 14 14" fill="none"
        stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
        <path d="M2.5 2.5h9a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H6L3 12V9.5h-.5a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1Z" />
      </svg>
    </button>
  );
}

interface AgentSelectProps {
  space: ThreadSpace;
  value: TermId | null | undefined;
  /** The label of the entry that names no terminal, or `null` when there is none. */
  none: string | null;
  disabled: boolean;
  /** The thread's `otherApp`, which a pick is made knowing. */
  seen: string | null;
  onChoose: (choice: ThreadChoice) => void;
}

export function AgentSelect({ space, value, none, disabled, seen, onChoose }: AgentSelectProps) {
  const shown = value === undefined || (value === null && none === null) ? CHOOSE : (value ?? NONE);
  return (
    <select
      aria-label="Agent"
      data-testid="thread-agent"
      value={shown}
      disabled={disabled}
      onChange={(event) => {
        const terminal = event.target.value === NONE ? null : (event.target.value as TermId);
        onChoose({ terminal, seen, instance: space.instance });
      }}
    >
      {shown === CHOOSE && <option value={CHOOSE} disabled>Choose an agent</option>}
      {space.agents.map((agent) => (
        <option key={agent.id} value={agent.id}>{agent.name}</option>
      ))}
      {none !== null && <option value={NONE}>{none}</option>}
    </select>
  );
}

export const alsoSends = (waiting: number): string => `Also sends ${waiting} waiting ${waiting === 1 ? 'request' : 'requests'}`;

/** The label of the select's entry that names no terminal, or `null` when there is none. */
function noAgent(thread: PanelThread | null, space: ThreadSpace): string | null {
  const bound = thread?.agent ?? null;
  if (bound === null) return 'No agent yet';
  // With another program there, the bound one is named no more.
  const there = thread!.otherApp !== null || space.agents.some((agent) => agent.id === bound.terminal);
  return there ? null : `${appName(bound)} (gone)`;
}

interface Shown {
  request: PanelRequest;
  view: RequestView;
}

/** The request the closed thread speaks for: the most urgent unfinished one, else the last finished. */
function summaryOf(shown: readonly Shown[]): { first: Shown | undefined; more: number } {
  const unfinished = shown.filter(({ request }) => isUnfinished(request));
  // Requests come oldest first: reversed, a tie goes to the newer.
  if (unfinished.length === 0) {
    const [last] = [...shown].reverse().sort((a, b) => b.request.updatedMs - a.request.updatedMs);
    return { first: last, more: 0 };
  }
  const [first] = [...unfinished].reverse().sort(
    (a, b) => a.view.urgency - b.view.urgency || b.request.createdMs - a.request.createdMs,
  );
  return { first, more: unfinished.length - 1 };
}

/** The plain requests as the list opens with them: newest first, but a question waiting for its answer before everything. */
export function listed(thread: PanelThread | null): DecimalU64[] {
  const asks = (request: PanelRequest): number => (request.phase === 'waiting' ? 1 : 0);
  return (thread?.requests ?? []).filter((request) => request.anchor === null).reverse()
    .sort((a, b) => asks(b) - asks(a)).map(({ id }) => id);
}

/** The rows in the order the list was opened with, then what arrived since, oldest first. */
function inOrder(shown: readonly Shown[], order: readonly DecimalU64[]): Shown[] {
  const place = ({ request }: Shown): number => {
    const at = order.indexOf(request.id);
    return at === -1 ? order.length : at;
  };
  return [...shown].sort((a, b) => place(a) - place(b) || a.request.createdMs - b.request.createdMs);
}

function Status({ view }: { view: RequestView }) {
  return (
    <>
      {view.spinner && <span className="request-spinner" aria-hidden="true" />}
      <strong>{view.label}</strong>
    </>
  );
}

/** A button of a row, or one that sends drafts: held back where a redraw just moved it. */
export function RowButton({ id, label, blocked, title, close, describedBy, justMoved, onPress }: {
  /** `<row>:<action>`, by which its place is known. */
  id: string;
  label: string;
  blocked: boolean;
  title?: string | undefined;
  /** It takes its row away, so the focus can move to the next one's. */
  close?: boolean;
  describedBy?: string | undefined;
  justMoved: (button: string) => boolean;
  onPress: (button: HTMLButtonElement) => void;
}) {
  return (
    <button
      type="button"
      data-button={id}
      className={close === true ? 'request-close' : undefined}
      aria-disabled={blocked ? 'true' : undefined}
      aria-describedby={describedBy}
      title={title}
      onKeyDown={(event) => {
        // A held key presses once.
        if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      }}
      onClick={(event) => {
        // A keyboard's click has no count; a double-click's second one presses nothing.
        if (blocked || event.detail > 1) return;
        if (event.detail === 1 && justMoved(id)) return;
        onPress(event.currentTarget);
      }}
    >
      {label}
    </button>
  );
}

/** Drop comes first in its row, so that it is always in the same place. */
export const dropFirst = (buttons: readonly ThreadButton[]): ThreadButton[] =>
  [...buttons].sort((a, b) => Number(removes(b.action)) - Number(removes(a.action)));

const removes = (action: ThreadButton['action']): boolean => action === 'close' || action === 'remove';

const ELSEWHERE: Partial<Record<CommentPlace['at'], string>> = {
  unloaded: "This file isn't loaded yet",
  gone: 'This file is no longer in the diff',
  hidden: 'These lines are no longer part of the diff',
  outdated: 'Outdated',
  changed: 'Changed since',
  undrawn: "Its diagram can't be drawn now",
};

/** Why it isn't where it was, for a text of a record or anything else. */
function elsewhere(anchor: CommentAnchor, at: CommentPlace['at']): string | undefined {
  const part = anchor.type === 'passage' ? anchor.of?.part : undefined;
  if (part !== undefined && at === 'gone') return `This ${part} is no longer there`;
  if (part !== undefined && at === 'unloaded') return `This ${part} isn't loaded`;
  return ELSEWHERE[at];
}

/** What it is on as the comment keeps it: the lines of a diff, or a text as it was drawn. */
export function Quote({ anchor }: { anchor: CommentAnchor }) {
  if (anchor.type === 'diff') {
    return <DiffQuote lines={anchor.lines} left={anchor.end - anchor.start + 1 - anchor.lines.length} />;
  }
  if (anchor.text === '') return null;
  const lines = anchor.text.split('\n');
  return <DiffQuote lines={lines.map((text, at) => ({ text, changed: false, cut: anchor.cut && at === lines.length - 1 }))} left={0} />;
}

/** The words of a new comment and the text around them, all of which go to the agent. */
function Words({ anchor }: { anchor: CommentAnchor }) {
  if (anchor.type !== 'passage') return null;
  return (
    // A long one scrolls, with the keyboard too.
    <blockquote className="request-words" tabIndex={0} aria-label="The words the comment is on, with the text around them">
      <span>{anchor.before}</span>
      {anchor.text}{anchor.cut && '…'}
      <span>{anchor.after}</span>
    </blockquote>
  );
}

/** Gives the focus back to where the comment was opened from: false where that is gone. */
function focusCommented(owner: Element, { anchor, by, id }: CommentBox, place: CommentPlace | null): boolean {
  if (anchor.type === 'diff') return focusPicked(owner, anchor, by, place?.at === 'outdated');
  const from = by === 'key' ? owner.querySelector<HTMLElement>('.view-panel-find-bar input')
    : id === null ? null : owner.querySelector<HTMLElement>(`[data-comment-mark~="${id}"]`);
  from?.focus({ preventScroll: true });
  return from != null;
}

const GO_THERE = { diff: 'Show in the diff', passage: 'Show in the text', part: 'Show in the diagram' } as const;

/** What a comment is on, as a button that goes there, and its words where the panel has them no more. */
export function Place({ anchor, place, away = false, quoted = false, onGo }: {
  anchor: CommentAnchor;
  place: CommentPlace | null;
  /** Another tab draws it, which `onGo` opens. */
  away?: boolean;
  /** Shows the words in any case. */
  quoted?: boolean;
  onGo: (to?: 'thread') => void;
}) {
  const { at, thread } = place ?? {};
  const label = linesLabel(anchor.type === 'part' ? anchor
    : { ...anchor, start: place?.start ?? anchor.start, end: place?.end ?? anchor.end });
  const lost = at === 'gone' || at === 'hidden' || at === 'outdated' || at === 'changed' || at === 'lost';
  const note = at === 'lost' ? `No longer in the ${anchor.type === 'part' ? 'diagram' : 'text'}`
    : place?.label !== undefined ? `Now "${place.label}"` : at === undefined ? undefined : elsewhere(anchor, at);
  const about = aboutLabel(anchor);
  const go = (label: string, title: string, to?: 'thread') => (
    <button type="button" title={title} onClick={(event) => {
      // WebKit focuses no clicked button, and the focus is to stay here.
      event.currentTarget.focus({ preventScroll: true });
      onGo(to);
    }}>
      {label}
    </button>
  );
  return (
    <>
      <p className="request-place">
        {away || at === 'here' || at === 'moved' || at === 'hidden' || at === 'outdated' || at === 'changed'
          || (at === 'undrawn' && place?.start !== undefined)
          ? go(label, GO_THERE[anchor.type]) : label}
        {note !== undefined && <span className="request-note">{note}</span>}
      </p>
      {about !== null && <p className="request-about">{thread === true ? go(about, 'Show the review thread', 'thread') : about}</p>}
      {(lost || quoted) && <Quote anchor={anchor} />}
    </>
  );
}

interface RowProps extends Shown {
  place: CommentPlace | null;
  onGo: (to?: 'thread') => void;
  thread: PanelThread;
  entry: ThreadEntry;
  space: ThreadSpace;
  onAnswer: () => void;
  onAct: (button: ThreadButton, terminal: TermId | undefined) => void;
  onChoose: (choice: RowChoice) => void;
  /** Whether a push moved the button under the pointer a moment ago. */
  justMoved: (button: string) => boolean;
}

/** A click this soon after a push moved its button was meant for what was there before. */
const SETTLE_MS = 500;
/** How long after the user's own call settles the change it made to a request may still be drawn. */
const OWN_MS = 1_000;
/** Stands for the request being asked among those the user acted on. */
const NEW_ROW = 'new';

/** Where each row button is on screen, by request and action. */
function placesOf(list: Element): Map<string, string> {
  return new Map([...list.querySelectorAll<HTMLElement>('[data-button]')].map((button) => {
    const { top, left } = button.getBoundingClientRect();
    return [button.dataset.button!, `${Math.round(top)},${Math.round(left)}`];
  }));
}

/**
 * A row whose agent must be picked by hand: its message may have been typed already, or the
 * terminal it went to now runs something else.
 */
const needsPick = (view: RequestView, thread: PanelThread): boolean =>
  thread.hold === 'other_program' || thread.otherApp !== null || !view.buttons.some((button) => button.action === 'send');

/**
 * Before the row's buttons go or change, the focus leaves them: after a drop to the next row's Drop,
 * never to a button that sends, else to the box or past it.
 */
function moveOn(row: Element | null, dropped: boolean): void {
  if (row === null || !row.contains(document.activeElement)) return;
  let next = dropped ? row.nextElementSibling : null;
  while (next !== null && next.querySelector('.request-close') === null) next = next.nextElementSibling;
  const target = next?.querySelector<HTMLElement>('.request-close')
    ?? row.closest('.request-thread')?.querySelector<HTMLElement>('textarea');
  if (target !== undefined && target !== null) target.focus();
  else focusFallback(ownerOf(row));
}

function Row({ place, onGo, request, view, thread, entry, space, onAnswer, onAct, onChoose, justMoved }: RowProps) {
  const row = useRef<HTMLLIElement>(null);
  const bound = thread.agent?.terminal;
  const choice = entry.rows[request.id];
  const value = choice === undefined || (needsPick(view, thread) && !choice.byUser)
    ? undefined
    : (picked(choice, space, thread) ?? undefined);
  const off = view.disabled || entry.out;
  const last = request.messages.at(-1)?.text;
  const alsoId = useId();
  // A send releases every queued message of the thread, not only this row's.
  const others = waitingRequests(thread.requests.filter((other) => other.id !== request.id));
  const sending = view.buttons.some((button) => button.action === 'send' || button.action === 'send_again');
  const also = others > 0 && sending && (view.agentSelect ? value : bound) !== undefined ? alsoSends(others) : null;
  return (
    <li ref={row} className="request-row" data-request={request.id} data-testid="thread-request">
      {request.anchor !== null && <Place anchor={request.anchor} place={place} onGo={onGo} />}
      {request.messages.map((message, index) => (
        <p key={index} className="request-message" data-author={message.from}>
          <span className="request-author">{message.from === 'user' ? 'You' : appName(message.by, message.by === null ? 'Agent' : 'The agent')}</span>
          {message.text}
        </p>
      ))}
      <p className="request-status">
        <Status view={view} />
        {view.note !== null && view.note !== last && <span className="request-note">{view.note}</span>}
      </p>
      {view.buttons.length > 0 && (
        <div className="request-buttons">
          {/* Drop comes first, so that a button or a select that appears never takes its place. */}
          {dropFirst(view.buttons).map((button) => {
            const sends = button.action === 'send' || button.action === 'send_again';
            const terminal = sends ? (view.agentSelect ? value : bound) : undefined;
            const drawn = (
              <RowButton
                key={button.action}
                id={`${request.id}:${button.action}`}
                label={button.label}
                close={removes(button.action)}
                describedBy={sends && also !== null ? alsoId : undefined}
                blocked={off || (sends && terminal === undefined)}
                title={view.disabled ? (view.note ?? undefined) : button.action === 'close' ? "The agent isn't stopped" : undefined}
                justMoved={justMoved}
                onPress={() => {
                  if (button.action === 'answer') {
                    onAnswer();
                    return;
                  }
                  moveOn(row.current, removes(button.action));
                  onAct(button, terminal);
                }}
              />
            );
            if (button.action !== 'close' || !view.agentSelect) return drawn;
            return (
              <Fragment key="close">
                {drawn}
                <AgentSelect
                  space={space}
                  value={value}
                  none={null}
                  disabled={off}
                  seen={thread.otherApp}
                  onChoose={(chosen) => onChoose({ ...chosen, byUser: true })}
                />
              </Fragment>
            );
          })}
        </div>
      )}
      {also !== null && <p id={alsoId} className="request-note">{also}</p>}
    </li>
  );
}

/** A comment not sent, in the list. */
function DraftRow({ draft, place, onGo, off, sendOff, also, justMoved, onEdit, onDelete, onSend }: {
  draft: PanelDraft;
  place: CommentPlace | null;
  onGo: (to?: 'thread') => void;
  off: boolean;
  /** No agent can be sent to now. */
  sendOff: boolean;
  /** What else its send takes along, or `null`. */
  also: string | null;
  justMoved: (button: string) => boolean;
  onEdit: () => void;
  onDelete: () => void;
  onSend: () => void;
}) {
  const row = useRef<HTMLLIElement>(null);
  const alsoId = useId();
  return (
    <li ref={row} className="request-row" data-request={draft.id} data-testid="thread-draft">
      <Place anchor={draft.anchor} place={place} onGo={onGo} />
      <p className="request-message">{draft.text}</p>
      <p className="request-status">
        <strong>Not sent</strong>
      </p>
      <div className="request-buttons">
        <RowButton id={`${draft.id}:edit`} label="Edit" blocked={off} justMoved={justMoved} onPress={onEdit} />
        <RowButton id={`${draft.id}:delete`} label="Delete" close blocked={off} justMoved={justMoved}
          onPress={() => {
            moveOn(row.current, true);
            onDelete();
          }} />
        <RowButton id={`${draft.id}:send`} label="Send" blocked={off || sendOff} justMoved={justMoved}
          describedBy={also === null ? undefined : alsoId}
          onPress={() => {
            moveOn(row.current, false);
            onSend();
          }} />
      </div>
      {also !== null && <p id={alsoId} className="request-note">{also}</p>}
    </li>
  );
}

/** One comment of the list: a draft, or one that was sent. */
type Comment = { id: DecimalU64; anchor: CommentAnchor } & ({ draft: PanelDraft } | { draft: undefined; sent: Shown });

const commentsOf = (drafts: readonly PanelDraft[], shown: readonly Shown[]): Comment[] => [
  ...drafts.map((draft): Comment => ({ id: draft.id, anchor: draft.anchor, draft })),
  ...shown.flatMap((sent): Comment[] => (sent.request.anchor === null ? []
    : [{ id: sent.request.id, anchor: sent.request.anchor, draft: undefined, sent }])),
];

interface BoxProps extends AskProps {
  title: string;
  entry: ThreadEntry;
  offered: ThreadSpace;
  offline: string | null;
  sendHint: string;
  /** An answer to `request` is out. */
  onAnswerSent: (request: string, call: Promise<boolean>) => void;
  /** A new request is on its way. */
  onAsked: (call: Promise<boolean>) => void;
  /** The focus was in the box as it went. */
  onLeftFocused: (owner: Element | null) => void;
  /** For a removed panel: closes what is left of it, where no modal footer does. */
  onDiscard: (() => void) | undefined;
}

function Box({ threads, space, panel, title, entry, offered, offline, sendHint, onAnswerSent, onAsked, onLeftFocused, onDiscard }: BoxProps) {
  const { store } = threads;
  const field = useRef<HTMLTextAreaElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const { thread, replyTo, out, gone } = entry;
  const draft = draftOf(entry);
  const { comment } = entry;
  const about = comment === null ? null : aboutLabel(comment.anchor);
  const unnamable = comment !== null && unquotable(comment.anchor);
  // Of another record than is shown now. A file is in the place itself.
  const away = comment !== null && (comment.anchor.type === 'diff' || (comment.anchor.type === 'passage' && comment.anchor.of !== undefined))
    && store.place(space, panel, comment.anchor)?.at === 'other' ? subjectLabel(comment.anchor) : null;

  // A layout effect's cleanup runs while the box is still in the document.
  const left = useRef(onLeftFocused);
  left.current = onLeftFocused;
  useLayoutEffect(() => {
    const box = root.current;
    return () => {
      // Asked here: the thread around the box may go with it.
      if (box?.contains(document.activeElement) === true) left.current(ownerOf(box));
    };
  }, []);

  const filled = (comment === null && replyTo === null ? entry.filledAt : undefined) ?? null;
  const note = useRef<HTMLParagraphElement>(null);
  const { above, below, seen, ready } = useFilledBox(field, note, filled, draft);
  const hiddenId = useId();

  // Only after a click: a box drawn again, after a tab switch or a reconnect, takes no focus.
  useEffect(() => {
    if (!entry.wantsFocus) return;
    if (field.current !== null && filled === null) focusText(field.current, comment);
    else if (field.current !== null) focusFilled(field.current);
    store.focused(space, panel);
  }, [comment, entry.wantsFocus, filled, panel, space, store]);

  const terminal = picked(entry.choice, offered, thread);
  const none = noAgent(thread, offered);
  const chosen = terminal !== undefined && (terminal !== null || none !== null);
  const question = replyTo === null ? undefined : thread?.requests.find((request) => request.id === replyTo);
  const answered = replyTo !== null && question?.phase !== 'waiting';
  const tooLong = bytes(draft) > REQUEST_MAX_BYTES;
  const waiting = thread === null ? 0 : waitingRequests(thread.requests);
  const blocked =
    out || offline !== null || offered.session === null || !chosen || answered || tooLong || draft.trim() === '';

  // A draft needs no agent; to send it does.
  const unsaved = out || offline !== null || offered.session === null || tooLong || unnamable || draft.trim() === '';
  const save = (): void => {
    if (!unsaved && offered.session !== null) void store.saveComment(space, panel, offered.session);
  };
  const send = (): void => {
    if (blocked || offered.session === null || terminal === undefined) return;
    if (!ready()) return;
    if (comment !== null) {
      if (!unnamable) void store.saveComment(space, panel, offered.session, { terminal });
      return;
    }
    const call = store.send(space, panel, terminal, offered.session);
    if (replyTo !== null) onAnswerSent(replyTo, call);
    else onAsked(call);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>): void => {
    if (event.key !== 'Enter' || !(event.metaKey || event.ctrlKey) || composing(event)) return;
    event.preventDefault();
    if (event.repeat) return;
    if (comment === null) send();
    else save();
  };

  return (
    <div ref={root} className="request-box">
      {/* A comment's lines are never cut: the numbers come last. */}
      <p className={comment !== null ? 'request-place' : 'request-note request-heading'}>
        {comment !== null ? linesLabel(comment.anchor) : replyTo === null ? 'New request' : 'Your answer'}
        {question !== undefined && !answered &&
          ` to: ${[...question.messages].reverse().find((m) => m.from === 'agent')?.text ?? ''}`}
        {away !== null && <span className="request-note">{away}</span>}
      </p>
      {about !== null && <p className="request-about">{about}</p>}
      {comment !== null && <Words anchor={comment.anchor} />}
      <textarea
        ref={field}
        rows={2}
        className={filled === null ? undefined : 'request-filled'}
        aria-describedby={above + below > 0 ? hiddenId : undefined}
        data-testid="thread-text"
        aria-label={comment !== null ? commentLabel(comment.anchor)
          : replyTo === null ? `Request about ${title}` : `Answer about ${title}`}
        placeholder={comment !== null ? 'Your comment' : replyTo === null ? 'Ask about this panel' : 'Your answer'}
        value={draft}
        readOnly={out || gone || unnamable}
        onChange={(event) => store.setDraft(space, panel, event.target.value)}
        onKeyDown={onKeyDown}
      />
      {above + below > 0 && (
        <p ref={note} id={hiddenId} className="request-note" data-testid="thread-hidden">
          {[[above, 'above'], [below, 'below']].filter(([count]) => count !== 0)
            .map(([count, where]) => `${count} more ${count === 1 ? 'line' : 'lines'} ${where}`).join(', ')}
          {!seen && '. Scroll through all of it to send.'}
        </p>
      )}
      {gone ? (
        <div className="request-buttons">
          <CopyText text={draft} />
          {onDiscard !== undefined && (
            <button type="button" onClick={onDiscard}>
              Close
            </button>
          )}
        </div>
      ) : (
        <>
          <div className="request-buttons">
            <AgentSelect
              space={offered}
              value={terminal}
              none={none}
              disabled={out}
              seen={thread?.otherApp ?? null}
              onChoose={(choice) => store.choose(space, panel, choice)}
            />
            {comment !== null && (
              <button
                type="button"
                data-testid="comment-save"
                aria-disabled={unsaved ? 'true' : undefined}
                title={offline ?? undefined}
                onClick={(event) => {
                  if (event.detail > 1) return;
                  save();
                  if (event.detail > 0) field.current?.focus();
                }}
              >
                {comment.id === null ? 'Add comment' : 'Save'}
              </button>
            )}
            <button
              type="button"
              data-testid="thread-send"
              aria-disabled={blocked || unnamable || !ready() ? 'true' : undefined}
              title={offline ?? undefined}
              onClick={(event) => {
                if (event.detail > 1) return;
                send();
                // WebKit focuses no clicked button, and takes the focus from the field.
                if (event.detail > 0) field.current?.focus();
              }}
            >
              {comment === null ? 'Send' : 'Send now'}
            </button>
            {comment !== null && comment.id !== null && (
              <button
                type="button"
                aria-disabled={out || offline !== null || offered.session === null ? 'true' : undefined}
                title={offline ?? undefined}
                onClick={(event) => {
                  if (event.detail > 1 || out || offline !== null || offered.session === null || comment.id === null) return;
                  void store.act(space, panel, { type: 'remove', id: comment.id }, offered.session);
                  if (event.detail > 0) field.current?.focus();
                }}
              >
                Delete
              </button>
            )}
            {comment === null && <span className="request-hint">{sendHint}</span>}
          </div>
          {unnamable && <p className="request-error">{`This ${comment.anchor.type === 'part' ? "part's ID" : "file's path"} is too long to quote, so it can't be commented on.`}</p>}
          {terminal === null && none !== null && <p className="request-note">The request waits until an agent is chosen.</p>}
          {typeof terminal === 'string' && waiting > 0 && (
            <p className="request-note">{alsoSends(waiting)}</p>
          )}
          {answered && <p className="request-note">That question was already answered.</p>}
          {tooLong && <p className="request-error">Too long: at most {REQUEST_MAX_BYTES} bytes.</p>}
        </>
      )}
    </div>
  );
}

/** Focuses a box with the caret after its text, where writing goes on. */
export function focusAtEnd(field: HTMLTextAreaElement): void {
  field.focus();
  field.setSelectionRange(field.value.length, field.value.length);
}

/**
 * Focuses the box the user asked for. What it was opened with for a review thread is selected, so
 * that typing replaces it.
 */
export function focusText(field: HTMLTextAreaElement, on: Pick<CommentBox, 'id' | 'anchor'> | null): void {
  focusAtEnd(field);
  if (on !== null && on.id === null && aboutLabel(on.anchor) !== null && field.value === ADDRESS_TEXT) field.select();
}

/** Copies `text`, and says that it did or why it didn't, until the text changes. */
export function CopyText({ text }: { text: string }) {
  const [copied, setCopied] = useState<{ text: string; said: string } | null>(null);
  const copy = async (): Promise<void> => {
    let said = 'Copied';
    try {
      if (navigator.clipboard === undefined) throw new Error('there is no clipboard here');
      await navigator.clipboard.writeText(text);
    } catch (cause) {
      said = `Couldn't copy: ${cause instanceof Error ? cause.message : String(cause)}`;
    }
    setCopied({ text, said });
  };
  return (
    <>
      <button type="button" onClick={() => void copy()}>
        Copy text
      </button>
      <span aria-live="polite" className="request-note">{copied?.text === text ? copied.said : ''}</span>
    </>
  );
}

/** The text kept of a removed panel, in one line, where another panel's thread is open. */
export function RemovedText({ threads, space, panel }: AskProps) {
  const entry = useThreadEntry(threads, space, panel);
  return (
    <div className="request-removed" data-testid="removed-text">
      <span className="request-note">Text for a removed panel</span>
      <CopyText text={draftOf(entry)} />
      <button
        type="button"
        onClick={(event) => {
          const button = event.currentTarget;
          const owner = button.contains(document.activeElement) ? ownerOf(button) : null;
          threads.store.discard(space, panel);
          focusFallback(owner);
        }}
      >
        Discard
      </button>
    </div>
  );
}

interface RequestThreadProps extends AskProps {
  /** The panel's title, for the names screen readers hear. */
  title: string;
  /** Why the host can't be reached now, or `null`. */
  offline: string | null;
  /** How the box says which keys send. */
  sendHint: string;
  /** The line carries its own Ask button and is always drawn, where there is no tile bar. */
  asks?: boolean;
  /** The tile it is drawn in. */
  tile?: string | undefined;
}

export function RequestThread({ threads, space, panel, title, offline, sendHint, asks = false, tile }: RequestThreadProps) {
  const { store } = threads;
  const entry = useThreadEntry(threads, space, panel);
  const offered = threads.space(space);
  const { thread, open, expanded, gone } = entry;
  const section = useRef<HTMLElement>(null);
  useUnansweredTick((thread?.requests ?? []).flatMap((request) => terminalsFor(offered, entry, request.id)));

  // What a box left behind by another tab saves its comment with.
  const session = useRef(offered.session);
  session.current = offline === null ? offered.session : null;
  useEffect(() => store.mounted(space, panel, () => session.current), [panel, space, store]);

  const off = offline ?? (offered.session === null ? NOT_LIVE : null);
  const now = Date.now();
  const shown: Shown[] = thread === null
    ? []
    : thread.requests.map((request) => ({
        request,
        view: requestView(request, thread, terminalsFor(offered, entry, request.id), now, off),
      }));

  // A held request's select starts where the box's would, and from then on changes only by the user's pick.
  useEffect(() => {
    if (!expanded || thread === null) return;
    for (const { request, view } of shown) {
      if (!view.agentSelect || needsPick(view, thread) || entry.rows[request.id] !== undefined) continue;
      const start = startingChoice(thread, offered);
      if (start.terminal !== null) store.chooseRow(space, panel, request.id, { ...start, byUser: false });
    }
  });

  const list = useRef<HTMLUListElement>(null);
  useEffect(() => store.drawn(space, panel, tile), [panel, space, store, tile]);

  // The user's own send brings its request into view, once the list has it.
  useLayoutEffect(() => {
    if (entry.scrollTo === null) return;
    const rows = list.current;
    const row = rows?.querySelector(`[data-request="${entry.scrollTo}"]`);
    if (rows !== null && (row === null || row === undefined)) return;
    if (rows !== null && row) rows.scrollTop += row.getBoundingClientRect().top - rows.getBoundingClientRect().top;
    store.scrolled(space, panel);
  });
  // After the scroll, so that the button is brought into view from where the list then stands.
  useLayoutEffect(() => {
    const id = entry.focusAnswer;
    if (id === null || list.current === null) return;
    list.current.querySelector<HTMLElement>(`[data-button="${id}:answer"]`)?.focus();
    store.answerFocused(space, panel);
  });

  // Comments on what the panel draws now, or all of them while that is nothing, then those on something else.
  const drafts = thread?.drafts ?? [];
  const here = (anchor: CommentAnchor): boolean => entry.shown === null || subjectOf(anchor) === entry.shown.subject;
  const rank = (anchor: CommentAnchor): number => store.rank(space, panel, anchor);
  // Looked for only while the list is there to say it.
  const place = (anchor: CommentAnchor | null) => (expanded && anchor !== null ? store.place(space, panel, anchor) : null);
  const goTo = (anchor: CommentAnchor | null, to?: 'thread') => { if (anchor !== null) store.goTo(space, panel, anchor, to); };
  const comments = commentsOf(drafts, shown).sort((a, b) => rank(a.anchor) - rank(b.anchor) || Number(a.id) - Number(b.id));
  const mine = comments.flatMap((comment) => (comment.draft !== undefined && here(comment.anchor) ? [comment.draft] : []));
  const others = new Map<string, { label: string; group: Comment[] }>();
  for (const comment of comments) {
    if (here(comment.anchor)) continue;
    const subject = subjectOf(comment.anchor);
    const held = others.get(subject) ?? { label: subjectLabel(comment.anchor), group: [] };
    held.group.push(comment);
    others.set(subject, held);
  }
  const plain = shown.filter(({ request }) => request.anchor === null);

  // The agent drafts go to: the box's pick, else where a pick would start.
  const choice = entry.choice ?? (thread === null ? null : startingChoice(thread, offered));
  const none = noAgent(thread, offered);
  const selected = picked(choice, offered, thread);
  // As in the box: naming no terminal is a pick only where the select offers it.
  const terminal = selected === null && none === null ? undefined : selected;
  // Sending drafts to an agent releases every waiting request of the thread with them.
  const waiting = thread === null ? 0 : waitingRequests(thread.requests);
  const also = typeof terminal === 'string' && waiting > 0 ? alsoSends(waiting) : null;
  const alsoId = useId();
  const agent = offered.agents.find((candidate) => candidate.id === terminal)?.name;
  const cantSend = offline !== null || offered.session === null || entry.out;

  // A redraw the user didn't ask for (a push, the agent's state, the idle tick) may move buttons
  // under the pointer. While it is drawn the page still shows where they were.
  const rowsNow = new Map<string, string>([
    ...shown.map(({ request, view }): [string, string] => [
      request.id,
      JSON.stringify([request.messages.length, view.label, view.note, view.buttons, view.agentSelect,
        request.anchor === null ? 0 : rank(request.anchor), place(request.anchor)?.at]),
    ]),
    ...drafts.map((draft): [string, string] => [draft.id, JSON.stringify([draft.text, rank(draft.anchor), here(draft.anchor), place(draft.anchor)?.at])]),
  ]);
  const drawnRows = useRef(rowsNow);
  /** The requests the user acted on whose next change hasn't been drawn: that one is the user's doing. */
  const own = useRef(new Map<string, { until: number }>());
  const places = useRef<Map<string, string> | null>(null);
  const movedAt = useRef(new Map<string, number>());
  /** Where the buttons were when last looked at. */
  const lastPlaces = useRef<Map<string, string> | null>(null);
  /** Looks at the buttons again; with `mark`, one found elsewhere was moved under the pointer. */
  const measure = useCallback((mark: boolean): void => {
    const before = lastPlaces.current;
    const now = section.current === null ? null : placesOf(section.current);
    lastPlaces.current = now;
    if (!mark || before === null || now === null) return;
    for (const [button, place] of now) {
      const was = before.get(button);
      if (was !== undefined && was !== place) movedAt.current.set(button, Date.now());
    }
  }, []);
  // What only the user changes here, and may move the buttons.
  const userState = JSON.stringify([
    open, expanded, entry.replyTo, entry.choice, entry.drafts, entry.order,
    Object.values(entry.rows).map((row) => (row.byUser ? row.terminal : null)),
  ]);
  const drawnUserState = useRef(userState);
  // The user's new request, where the reply beats the push that draws it.
  const sentId = entry.scrollTo;
  if (sentId !== null && !drawnRows.current.has(sentId) && !own.current.has(sentId)) {
    own.current.set(sentId, { until: Date.now() + OWN_MS });
  }
  /** Marks the request before its call settles, since its push may come first. A refusal changed nothing. */
  const expectChange = (id: string, call: Promise<boolean>): void => {
    const mark = { until: Infinity };
    own.current.set(id, mark);
    void call.then((taken) => {
      if (own.current.get(id) !== mark) return;
      if (taken) mark.until = Date.now() + OWN_MS;
      else own.current.delete(id);
    });
  };
  const changed = [...new Set([...rowsNow.keys(), ...drawnRows.current.keys()])]
    .filter((id) => rowsNow.get(id) !== drawnRows.current.get(id));
  // A request the user is just asking has no number yet: its push may come before the reply.
  const added = changed.filter((id) => !drawnRows.current.has(id));
  const expected = (id: string): boolean => (own.current.get(id)?.until ?? 0) >= Date.now();
  const asked = changed.every((id) => expected(id) || (added.includes(id) && expected(NEW_ROW)));
  // Buttons the user's own change brings, such as a list just opened, didn't move under the pointer.
  if (changed.length > 0 && !asked && drawnUserState.current === userState && section.current !== null) {
    places.current = placesOf(section.current);
  }
  useLayoutEffect(() => {
    drawnRows.current = rowsNow;
    for (const id of changed) own.current.delete(id);
    if (added.length > 0) own.current.delete(NEW_ROW);
    const before = places.current;
    places.current = null;
    if (before !== null && section.current !== null) {
      for (const [button, place] of placesOf(section.current)) {
        if (before.get(button) !== place) movedAt.current.set(button, Date.now());
      }
    }
    // With the rows as they were, something else moved them: the panel above grew, or a line came.
    measure(before === null && changed.length === 0 && drawnUserState.current === userState);
    drawnUserState.current = userState;
  });
  // The panel around the thread can change size with no redraw here.
  const guarded = expanded || mine.length > 0;
  useEffect(() => {
    const owner = section.current === null ? null : ownerOf(section.current);
    if (!guarded || owner === null || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => measure(true));
    for (const element of [owner, ...owner.querySelectorAll(':scope > *, .records-modal-body > *')]) {
      observer.observe(element);
    }
    return () => observer.disconnect();
  }, [guarded, measure]);
  const justMoved = (button: string): boolean => Date.now() - (movedAt.current.get(button) ?? -SETTLE_MS) < SETTLE_MS;

  // What had the focus in the box left with it: the user closed it, or sent the answer.
  const leftFocused = useRef<Element | null>(null);
  // The comment the box was last on, for the way back to its lines.
  const commented = useRef<CommentBox | null>(null);
  if (open) commented.current = entry.comment;
  useLayoutEffect(() => {
    const owner = leftFocused.current;
    leftFocused.current = null;
    if (owner !== null && (document.activeElement === null || document.activeElement === document.body)) {
      const lines = commented.current;
      if (lines === null || !focusCommented(owner, lines, store.place(space, panel, lines.anchor))) focusFallback(owner);
    }
  });

  if (!asks && !open && shown.length === 0 && drafts.length === 0) return null;

  const { first, more } = summaryOf(shown);
  const unfinished = shown.filter(({ request }) => isUnfinished(request)).length;
  const onKeyDown = (event: KeyboardEvent<HTMLElement>): void => {
    if (event.key !== 'Escape' || !open || gone || composing(event)) return;
    event.preventDefault();
    event.stopPropagation();
    if (entry.comment !== null) {
      // The box gives the focus back as it goes.
      store.leave(space, panel, session.current);
      return;
    }
    const owner = ownerOf(event.currentTarget);
    store.close(space, panel);
    focusFallback(owner);
  };
  const rows = expanded ? inOrder(plain, entry.order) : [];
  const toggle = () => store.toggle(space, panel, listed(thread));
  // A call that will close the box starts from its field, so that the focus goes back as after Save.
  const intoBox = (ids: readonly DecimalU64[]) => {
    const edited = entry.comment?.id;
    if (edited != null && ids.includes(edited)) section.current?.querySelector('textarea')?.focus();
  };
  const sendDrafts = (ids: DecimalU64[]) => {
    if (cantSend || offered.session === null || terminal === undefined) return;
    intoBox(ids);
    const call = store.sendDrafts(space, panel, ids, terminal, offered.session);
    for (const id of ids) expectChange(id, call);
  };
  const sendAll = (of: readonly PanelDraft[]) => `Send ${of.length}${agent === undefined ? '' : ` to ${agent}`}`;
  const requestRow = ({ request, view }: Shown) => (
    <Row
      key={request.id}
      request={request}
      place={place(request.anchor)}
      onGo={(to) => goTo(request.anchor, to)}
      view={view}
      justMoved={justMoved}
      thread={thread!}
      entry={entry}
      space={offered}
      onAnswer={() => openBox(threads, space, panel, request.id)}
      onChoose={(choice) => store.chooseRow(space, panel, request.id, choice)}
      onAct={(button, to) => {
        if (offered.session === null) return;
        if (button.action === 'close' || button.action === 'remove') {
          expectChange(request.id, store.act(space, panel, { type: button.action, id: request.id }, offered.session));
        } else if (to !== undefined) {
          const requests = button.action === 'send_again' ? [request.id] : [];
          expectChange(request.id, store.act(space, panel, { type: 'send', requests, terminal: to }, offered.session));
        }
      }}
    />
  );
  const commentRow = (comment: Comment) => (comment.draft === undefined ? requestRow(comment.sent) : (
    <DraftRow
      key={comment.id}
      draft={comment.draft}
      place={place(comment.anchor)}
      onGo={(to) => goTo(comment.anchor, to)}
      off={offline !== null || offered.session === null || entry.out}
      sendOff={terminal === undefined}
      also={also}
      justMoved={justMoved}
      onEdit={() => store.edit(space, panel, comment.draft, startingChoice(thread, offered), session.current)}
      onDelete={() => {
        if (offered.session === null) return;
        intoBox([comment.draft.id]);
        expectChange(comment.id, store.act(space, panel, { type: 'remove', id: comment.id }, offered.session));
      }}
      onSend={() => sendDrafts([comment.id])}
    />
  ));

  return (
    <section
      ref={section}
      className="request-thread"
      data-own-keys={open ? 'inside' : undefined}
      data-testid="request-thread"
      aria-label={`Requests on ${title}`}
      onKeyDown={onKeyDown}
    >
      {!gone && (
        <div className={mine.length > 0 && !expanded ? 'request-line request-line-wraps' : 'request-line'}>
          <div className="request-summary" data-testid="thread-summary">
            <p className="request-state">
              {mine.length === 0 && first?.view.spinner === true && <span className="request-spinner" aria-hidden="true" />}
              {/* Only the state is announced: what an agent wrote is read when the user goes to it. */}
              <span role="status" data-testid="thread-state">
                <strong>
                  {mine.length > 0 ? `${mine.length} ${mine.length === 1 ? 'comment' : 'comments'} not sent`
                    : first?.view.label ?? (drafts.length === 0 ? undefined
                      : `${drafts.length} ${drafts.length === 1 ? 'comment' : 'comments'} on ${
                        drafts.every(({ anchor }) => anchor.type === 'diff') ? 'another diff' : 'something else'}`)}
                </strong>
              </span>
              {/* The open list says the rest right below. */}
              {!expanded && mine.length === 0 && first !== undefined && first.view.note !== null && (
                <span className="request-note">{first.view.note}</span>
              )}
            </p>
            {/* Beside the two lines, so that they never cut it off. */}
            {(mine.length > 0 ? unfinished : more) > 0 && (
              <span className="request-note request-more">+{mine.length > 0 ? unfinished : more} more</span>
            )}
          </div>
          {mine.length > 0 && !expanded && (
            <RowButton
              id="drafts:send"
              label={agent === undefined ? 'Choose an agent' : sendAll(mine)}
              describedBy={also === null ? undefined : alsoId}
              blocked={agent !== undefined && cantSend}
              title={offline ?? undefined}
              justMoved={justMoved}
              onPress={() => (agent === undefined ? toggle() : sendDrafts(mine.map((draft) => draft.id)))}
            />
          )}
          {(shown.length > 0 || drafts.length > 0) && (
            <button type="button" aria-label={expanded ? 'Hide requests' : 'Show requests'} aria-expanded={expanded}
              onClick={toggle}>
              {expanded ? 'Hide' : 'Show'}
            </button>
          )}
          {asks && (
            <button type="button" data-ask="" aria-expanded={open} onClick={() => openBox(threads, space, panel)}>
              Ask
            </button>
          )}
        </div>
      )}
      {mine.length > 0 && !expanded && also !== null && <p id={alsoId} className="request-note">{also}</p>}
      {/* Not beside the box: a short tile has no room for both. */}
      {expanded && drafts.length > 0 && !open && (
        <div className="request-buttons request-drafts">
          <AgentSelect
            space={offered}
            value={terminal}
            none={none}
            disabled={entry.out}
            seen={thread?.otherApp ?? null}
            onChoose={(chosen) => store.choose(space, panel, chosen)}
          />
          {mine.length > 0 && (
            <RowButton id="drafts:send" label={sendAll(mine)} blocked={cantSend || terminal === undefined}
              describedBy={also === null ? undefined : alsoId}
              title={offline ?? undefined} justMoved={justMoved} onPress={() => sendDrafts(mine.map((draft) => draft.id))} />
          )}
          {mine.length > 0 && also !== null && <p id={alsoId} className="request-note">{also}</p>}
        </div>
      )}
      {expanded && thread !== null && (
        <ul ref={list} className="request-list" aria-label="Requests" onScroll={() => measure(false)}>
          {comments.filter((comment) => here(comment.anchor)).map(commentRow)}
          {rows.map(requestRow)}
          {[...others].map(([subject, { label, group }], index) => {
            const unsent = group.flatMap((comment) => (comment.draft === undefined ? [] : [comment.draft]));
            return (
              <Fragment key={subject}>
                <li className="request-group">
                  <span>{label}</span>
                  {unsent.length > 0 && (
                    <RowButton id={`${subject}:send`} label={sendAll(unsent)} blocked={cantSend || terminal === undefined}
                      describedBy={also === null ? undefined : `${alsoId}-${index}`}
                      justMoved={justMoved} onPress={() => sendDrafts(unsent.map((draft) => draft.id))} />
                  )}
                  {unsent.length > 0 && also !== null && (
                    <span id={`${alsoId}-${index}`} className="request-note">{also}</span>
                  )}
                </li>
                {group.map(commentRow)}
              </Fragment>
            );
          })}
        </ul>
      )}
      {gone && !asks && <p role="status">This panel is gone.</p>}
      {entry.error !== null && (
        <p className="request-error" role="alert">
          {entry.error}
        </p>
      )}
      {open && (
        <Box
          threads={threads}
          space={space}
          panel={panel}
          title={title}
          entry={entry}
          offered={offered}
          offline={offline}
          sendHint={sendHint}
          onAnswerSent={expectChange}
          onAsked={(call) => expectChange(NEW_ROW, call)}
          onDiscard={asks ? undefined : () => {
            const owner = section.current === null ? null : ownerOf(section.current);
            store.discard(space, panel);
            focusFallback(owner);
          }}
          onLeftFocused={(owner) => {
            leftFocused.current = owner;
          }}
        />
      )}
    </section>
  );
}
