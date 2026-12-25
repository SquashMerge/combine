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
  useSyncExternalStore,
} from 'react';
import type { DecimalU64, TermId } from '../model/ids';
import {
  EMPTY_THREAD_ENTRY,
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
  requestView,
  waitingRequests,
} from '../model/panelThreads';
import type { SpaceKey } from '../model/space';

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
function startingChoice(thread: PanelThread | null, space: ThreadSpace): ThreadChoice {
  const { instance } = space;
  const bound = thread?.agent?.terminal ?? null;
  // Another program where the agent was: no other one is offered in its place, the user picks.
  if (thread !== null && thread.otherApp !== null && bound !== null) return { terminal: bound, seen: null, instance };
  const there = (wanted: TermId | null) => space.agents.find((agent) => agent.id === wanted)?.id;
  return { terminal: there(bound) ?? there(space.lastAgent) ?? null, seen: null, instance };
}

/** The picked terminal if it can still be sent to, `null` for none, `undefined` if it has gone. */
function picked(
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
const composing = (event: KeyboardEvent): boolean => event.nativeEvent.isComposing || event.keyCode === 229;

/**
 * Where the focus goes when what had it, in the thread inside `root`, leaves: the button that opens
 * the box, else the thread's Show button, else the tile's shown tab.
 */
function focusFallback(root: Element | null): void {
  const target = root?.querySelector<HTMLElement>('[data-ask]:not(:disabled)')
    ?? root?.querySelector<HTMLElement>('.request-line button')
    ?? root?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
  target?.focus();
}

const ownerOf = (element: Element): Element | null => element.closest('.tile, .records-modal');

/** Redraws when an idle agent next reaches the age that leaves a request unanswered. */
function useUnansweredTick(terminals: readonly ThreadTerminal[]): void {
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
}

interface AskProps {
  threads: PanelThreads;
  space: SpaceKey;
  panel: string;
}

function openBox(threads: PanelThreads, space: SpaceKey, panel: string): void {
  threads.store.open(space, panel, startingChoice(threads.store.entry(space, panel).thread, threads.space(space)));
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

function AgentSelect({ space, value, none, disabled, seen, onChoose }: AgentSelectProps) {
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

const alsoSends = (waiting: number): string => `Also sends ${waiting} waiting ${waiting === 1 ? 'request' : 'requests'}`;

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

/** Newest first, but a question waiting for its answer comes before everything. */
function listed(shown: readonly Shown[]): Shown[] {
  const asks = ({ request }: Shown): number => (request.phase === 'waiting' ? 1 : 0);
  return [...shown].reverse().sort((a, b) => asks(b) - asks(a));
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

interface RowProps extends Shown {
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

function Row({ request, view, thread, entry, space, onAnswer, onAct, onChoose, justMoved }: RowProps) {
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
          {[...view.buttons].sort((a, b) => Number(b.action === 'close') - Number(a.action === 'close')).map((button) => {
            const sends = button.action === 'send' || button.action === 'send_again';
            const terminal = sends ? (view.agentSelect ? value : bound) : undefined;
            const blocked = off || (sends && terminal === undefined);
            const drawn = (
              <button
                key={button.action}
                type="button"
                data-button={`${request.id}:${button.action}`}
                className={button.action === 'close' ? 'request-close' : undefined}
                aria-disabled={blocked ? 'true' : undefined}
                aria-describedby={sends && also !== null ? alsoId : undefined}
                title={view.disabled ? (view.note ?? undefined) : button.action === 'close' ? "The agent isn't stopped" : undefined}
                onKeyDown={(event) => {
                  // A held key presses once.
                  if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
                }}
                onClick={(event) => {
                  // A keyboard's click has no count; a double-click's second one presses nothing.
                  if (blocked || event.detail > 1) return;
                  if (event.detail === 1 && justMoved(`${request.id}:${button.action}`)) return;
                  if (button.action === 'answer') {
                    onAnswer();
                    return;
                  }
                  moveOn(row.current, button.action === 'close');
                  onAct(button, terminal);
                }}
              >
                {button.label}
              </button>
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

interface BoxProps extends AskProps {
  title: string;
  entry: ThreadEntry;
  offered: ThreadSpace;
  offline: string | null;
  sendHint: string;
  /** An answer to `request` is out. */
  onAnswerSent: (request: string, call: Promise<boolean>) => void;
  /** The focus was in the box as it went. */
  onLeftFocused: () => void;
  /** For a removed panel: closes what is left of it, where no modal footer does. */
  onDiscard: (() => void) | undefined;
}

function Box({ threads, space, panel, title, entry, offered, offline, sendHint, onAnswerSent, onLeftFocused, onDiscard }: BoxProps) {
  const { store } = threads;
  const field = useRef<HTMLTextAreaElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const { thread, replyTo, out, gone } = entry;
  const draft = draftOf(entry);

  // A layout effect's cleanup runs while the box is still in the document.
  const left = useRef(onLeftFocused);
  left.current = onLeftFocused;
  useLayoutEffect(() => {
    const box = root.current;
    return () => {
      if (box?.contains(document.activeElement) === true) left.current();
    };
  }, []);

  // Only after a click: a box drawn again, after a tab switch or a reconnect, takes no focus.
  useEffect(() => {
    if (!entry.wantsFocus) return;
    field.current?.focus();
    store.focused(space, panel);
  }, [entry.wantsFocus, panel, space, store]);

  const terminal = picked(entry.choice, offered, thread);
  const bound = thread?.agent ?? null;
  // With another program there, the bound one is named no more.
  const named = thread !== null && thread.otherApp === null;
  const none = bound === null
    ? 'No agent yet'
    : !named || offered.agents.some((agent) => agent.id === bound.terminal) ? null : `${appName(bound)} (gone)`;
  const chosen = terminal !== undefined && (terminal !== null || none !== null);
  const question = replyTo === null ? undefined : thread?.requests.find((request) => request.id === replyTo);
  const answered = replyTo !== null && question?.phase !== 'waiting';
  const tooLong = bytes(draft) > REQUEST_MAX_BYTES;
  const waiting = thread === null ? 0 : waitingRequests(thread.requests);
  const blocked =
    out || offline !== null || offered.session === null || !chosen || answered || tooLong || draft.trim() === '';

  const send = (): void => {
    if (blocked || offered.session === null || terminal === undefined) return;
    const call = store.send(space, panel, terminal, offered.session);
    if (replyTo !== null) onAnswerSent(replyTo, call);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>): void => {
    if (event.key !== 'Enter' || !(event.metaKey || event.ctrlKey) || composing(event)) return;
    event.preventDefault();
    if (!event.repeat) send();
  };

  return (
    <div ref={root} className="request-box">
      <p className="request-note request-heading">
        {replyTo === null ? 'New request' : 'Your answer'}
        {question !== undefined && !answered &&
          ` to: ${[...question.messages].reverse().find((m) => m.from === 'agent')?.text ?? ''}`}
      </p>
      <textarea
        ref={field}
        rows={2}
        data-testid="thread-text"
        aria-label={replyTo === null ? `Request about ${title}` : `Answer about ${title}`}
        placeholder={replyTo === null ? 'Ask about this panel' : 'Your answer'}
        value={draft}
        readOnly={out || gone}
        onChange={(event) => store.setDraft(space, panel, event.target.value)}
        onKeyDown={onKeyDown}
      />
      {gone ? (
        <div className="request-buttons">
          <button type="button" onClick={() => copy(draft)}>
            Copy text
          </button>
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
            <button
              type="button"
              data-testid="thread-send"
              aria-disabled={blocked ? 'true' : undefined}
              title={offline ?? undefined}
              onClick={(event) => {
                send();
                // WebKit focuses no clicked button, and takes the focus from the field.
                if (event.detail > 0) field.current?.focus();
              }}
            >
              Send
            </button>
            <span className="request-hint">{sendHint}</span>
          </div>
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

const copy = (text: string): void => void navigator.clipboard?.writeText(text).catch(() => undefined);

/** The text kept of a removed panel, in one line, where another panel's thread is open. */
export function RemovedText({ threads, space, panel }: AskProps) {
  const entry = useThreadEntry(threads, space, panel);
  return (
    <div className="request-removed" data-testid="removed-text">
      <span className="request-note">Text for a removed panel</span>
      <button type="button" onClick={() => copy(draftOf(entry))}>
        Copy text
      </button>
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
  // An idle agent's 30 s count for each request from the later of its turning idle and that request's last change.
  const terminalsFor = (request: DecimalU64): ThreadTerminal[] => offered.terminals.map((terminal) =>
    terminal.idleSinceMs === undefined
      ? terminal
      : { ...terminal, idleSinceMs: Math.max(terminal.idleSinceMs, entry.changed[request]?.at ?? 0) });
  useUnansweredTick((thread?.requests ?? []).flatMap((request) => terminalsFor(request.id)));

  const off = offline ?? (offered.session === null ? NOT_LIVE : null);
  const now = Date.now();
  const shown: Shown[] = thread === null
    ? []
    : thread.requests.map((request) => ({
        request,
        view: requestView(request, thread, terminalsFor(request.id), now, off),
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

  // A redraw the user didn't ask for (a push, the agent's state, the idle tick) may move buttons
  // under the pointer. While it is drawn the page still shows where they were.
  const rowsNow = new Map<string, string>(shown.map(({ request, view }) => [
    request.id,
    JSON.stringify([request.messages.length, view.label, view.note, view.buttons, view.agentSelect]),
  ]));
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
    const now = list.current === null ? null : placesOf(list.current);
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
  const asked = changed.every((id) => (own.current.get(id)?.until ?? 0) >= Date.now());
  if (changed.length > 0 && !asked && list.current !== null) places.current = placesOf(list.current);
  useLayoutEffect(() => {
    drawnRows.current = rowsNow;
    for (const id of changed) own.current.delete(id);
    const before = places.current;
    places.current = null;
    if (before !== null && list.current !== null) {
      for (const [button, place] of placesOf(list.current)) {
        if (before.get(button) !== place) movedAt.current.set(button, Date.now());
      }
    }
    // With the rows as they were, something else moved them: the panel above grew, or a line came.
    measure(before === null && changed.length === 0 && drawnUserState.current === userState);
    drawnUserState.current = userState;
  });
  // The panel around the thread can change size with no redraw here.
  useEffect(() => {
    const owner = section.current === null ? null : ownerOf(section.current);
    if (!expanded || owner === null || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => measure(true));
    for (const element of [owner, ...owner.querySelectorAll(':scope > *, .records-modal-body > *')]) {
      observer.observe(element);
    }
    return () => observer.disconnect();
  }, [expanded, measure]);
  const justMoved = (button: string): boolean => Date.now() - (movedAt.current.get(button) ?? -SETTLE_MS) < SETTLE_MS;

  // What had the focus in the box left with it: the user closed it, or sent the answer.
  const leftFocused = useRef<Element | null>(null);
  useLayoutEffect(() => {
    const owner = leftFocused.current;
    leftFocused.current = null;
    if (owner !== null && (document.activeElement === null || document.activeElement === document.body)) {
      focusFallback(owner);
    }
  });

  if (!asks && !open && shown.length === 0) return null;

  const { first, more } = summaryOf(shown);
  const onKeyDown = (event: KeyboardEvent<HTMLElement>): void => {
    if (event.key !== 'Escape' || !open || gone || composing(event)) return;
    event.preventDefault();
    event.stopPropagation();
    const owner = ownerOf(event.currentTarget);
    store.close(space, panel);
    focusFallback(owner);
  };
  const rows = expanded ? inOrder(shown, entry.order) : [];

  return (
    <section
      ref={section}
      className="request-thread"
      data-testid="request-thread"
      aria-label={`Requests on ${title}`}
      onKeyDown={onKeyDown}
    >
      {!gone && (
        <div className="request-line">
          <div className="request-summary" data-testid="thread-summary">
            <p className="request-state">
              {first?.view.spinner === true && <span className="request-spinner" aria-hidden="true" />}
              {/* Only the state is announced: what an agent wrote is read when the user goes to it. */}
              <span role="status" data-testid="thread-state">
                <strong>{first?.view.label}</strong>
              </span>
              {/* The open list says the rest right below. */}
              {!expanded && first !== undefined && first.view.note !== null && (
                <span className="request-note">{first.view.note}</span>
              )}
            </p>
            {/* Beside the two lines, so that they never cut it off. */}
            {more > 0 && <span className="request-note request-more">+{more} more</span>}
          </div>
          {shown.length > 0 && (
            <button
              type="button"
              aria-label={expanded ? 'Hide requests' : 'Show requests'}
              aria-expanded={expanded}
              onClick={() => store.toggle(space, panel, listed(shown).map(({ request }) => request.id))}
            >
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
      {expanded && thread !== null && (
        <ul ref={list} className="request-list" aria-label="Requests" onScroll={() => measure(false)}>
          {rows.map(({ request, view }) => (
            <Row
              key={request.id}
              request={request}
              view={view}
              justMoved={justMoved}
              thread={thread}
              entry={entry}
              space={offered}
              onAnswer={() => store.open(space, panel, startingChoice(thread, offered), request.id)}
              onChoose={(choice) => store.chooseRow(space, panel, request.id, choice)}
              onAct={(button, terminal) => {
                if (offered.session === null) return;
                if (button.action === 'close') {
                  expectChange(request.id, store.act(space, panel, { type: 'close', id: request.id }, offered.session));
                } else if (terminal !== undefined) {
                  const requests = button.action === 'send_again' ? [request.id] : [];
                  expectChange(request.id, store.act(space, panel, { type: 'send', requests, terminal }, offered.session));
                }
              }}
            />
          ))}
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
          onDiscard={asks ? undefined : () => {
            const owner = section.current === null ? null : ownerOf(section.current);
            store.discard(space, panel);
            focusFallback(owner);
          }}
          onLeftFocused={() => {
            leftFocused.current = section.current === null ? null : ownerOf(section.current);
          }}
        />
      )}
    </section>
  );
}
