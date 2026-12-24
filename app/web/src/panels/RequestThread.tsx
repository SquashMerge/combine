/**
 * A panel's request thread (#378): one line that says how the newest request stands, the list
 * behind it and the box that asks. Nothing here opens or takes the focus but by the user's click.
 * What the user and the agent wrote is drawn as plain text, never as markup.
 */
import { type KeyboardEvent, useEffect, useLayoutEffect, useReducer, useRef } from 'react';
import type { DecimalU64, TermId } from '../model/ids';
import {
  IDLE_UNANSWERED_MS,
  REQUEST_MAX_BYTES,
  type PanelRequest,
  type PanelThread,
  type RequestView,
  type ThreadButton,
  type ThreadTerminal,
  isUnfinished,
  requestView,
  waitingRequests,
} from '../model/panelThreads';
import type { SpaceKey } from '../model/space';
import { isMacPlatform, shortcutLabel } from '../shell/platform';
import {
  type PanelThreads,
  type RowChoice,
  type ThreadChoice,
  type ThreadEntry,
  type ThreadSpace,
  draftOf,
  useThreadEntry,
} from '../shell/usePanelThreads';

/** Why buttons are off while the host is connected but its terminal list isn't live yet. */
const NOT_LIVE = 'Reconnecting';

/** The select's value for a picked agent that isn't there, and for the entry that names none. */
const CHOOSE = '?';
const NONE = '';

const bytes = (text: string): number => new TextEncoder().encode(text).length;

/** Where a panel's pick starts: the bound agent, else the last-focused one, else none. */
function startingChoice(thread: PanelThread | null, space: ThreadSpace): ThreadChoice {
  const bound = thread?.agent?.terminal ?? null;
  const wanted = bound ?? space.lastAgent;
  const terminal = space.agents.some((agent) => agent.id === wanted) ? wanted : null;
  return { terminal, instance: space.instance };
}

/** The picked terminal if it can still be sent to, `null` for none, `undefined` if it has gone. */
function picked(choice: ThreadChoice | null, space: ThreadSpace): TermId | null | undefined {
  if (choice === null || choice.terminal === null) return null;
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
  onChoose: (choice: ThreadChoice) => void;
}

function AgentSelect({ space, value, none, disabled, onChoose }: AgentSelectProps) {
  const shown = value === undefined || (value === null && none === null) ? CHOOSE : (value ?? NONE);
  return (
    <select
      aria-label="Agent"
      data-testid="thread-agent"
      value={shown}
      disabled={disabled}
      onChange={(event) => {
        const terminal = event.target.value === NONE ? null : (event.target.value as TermId);
        onChoose({ terminal, instance: space.instance });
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

interface Shown {
  request: PanelRequest;
  view: RequestView;
}

/** The request the closed thread speaks for: the most urgent unfinished one, else the last finished. */
function summaryOf(shown: readonly Shown[]): { first: Shown | undefined; more: number } {
  const unfinished = shown.filter(({ request }) => isUnfinished(request));
  if (unfinished.length === 0) {
    const [last] = [...shown].sort((a, b) => b.request.updatedMs - a.request.updatedMs);
    return { first: last, more: 0 };
  }
  const [first] = [...unfinished].sort(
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
}

/**
 * A row whose agent must be picked by hand: its message may have been typed already, or the
 * terminal it went to now runs something else.
 */
const needsPick = (view: RequestView, thread: PanelThread): boolean =>
  thread.hold === 'other_program' || !view.buttons.some((button) => button.action === 'send');

/** Before the row's button goes, the focus moves to the next row's, else to the box or past it. */
function moveOn(row: Element | null): void {
  if (row === null || !row.contains(document.activeElement)) return;
  let next = row.nextElementSibling;
  while (next !== null && next.querySelector('button') === null) next = next.nextElementSibling;
  const target = next?.querySelector<HTMLElement>('button')
    ?? row.closest('.request-thread')?.querySelector<HTMLElement>('textarea');
  if (target !== undefined && target !== null) target.focus();
  else focusFallback(ownerOf(row));
}

function Row({ request, view, thread, entry, space, onAnswer, onAct, onChoose }: RowProps) {
  const row = useRef<HTMLLIElement>(null);
  const bound = thread.agent?.terminal;
  const choice = entry.rows[request.id];
  const value = choice === undefined || (needsPick(view, thread) && !choice.byUser)
    ? undefined
    : (picked(choice, space) ?? undefined);
  const off = view.disabled || entry.out;
  const last = request.messages.at(-1)?.text;
  return (
    <li ref={row} className="request-row" data-testid="thread-request">
      {request.messages.map((message, index) => (
        <p key={index} className="request-message" data-author={message.from}>
          <span className="request-author">{message.from === 'user' ? 'You' : (message.by?.app ?? 'Agent')}</span>
          {message.text}
        </p>
      ))}
      <p className="request-status">
        <Status view={view} />
        {view.note !== null && view.note !== last && <span className="request-note">{view.note}</span>}
      </p>
      {view.buttons.length > 0 && (
        <div className="request-buttons">
          {view.agentSelect && (
            <AgentSelect
              space={space}
              value={value}
              none={null}
              disabled={off}
              onChoose={(chosen) => onChoose({ ...chosen, byUser: true })}
            />
          )}
          {view.buttons.map((button) => {
            const sends = button.action === 'send' || button.action === 'send_again';
            const terminal = sends ? (view.agentSelect ? value : bound) : undefined;
            const blocked = off || (sends && terminal === undefined);
            return (
              <button
                key={button.action}
                type="button"
                className={button.action === 'close' ? 'request-close' : undefined}
                aria-disabled={blocked ? 'true' : undefined}
                title={view.disabled ? (view.note ?? undefined) : button.action === 'close' ? "The agent isn't stopped" : undefined}
                onClick={() => {
                  if (blocked) return;
                  if (button.action === 'answer') {
                    onAnswer();
                    return;
                  }
                  moveOn(row.current);
                  onAct(button, terminal);
                }}
              >
                {button.label}
              </button>
            );
          })}
        </div>
      )}
    </li>
  );
}

interface BoxProps extends AskProps {
  title: string;
  entry: ThreadEntry;
  offered: ThreadSpace;
  offline: string | null;
  /** The focus was in the box as it went. */
  onLeftFocused: () => void;
}

function Box({ threads, space, panel, title, entry, offered, offline, onLeftFocused }: BoxProps) {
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

  const terminal = picked(entry.choice, offered);
  const bound = thread?.agent ?? null;
  const none = bound === null
    ? 'No agent yet'
    : offered.agents.some((agent) => agent.id === bound.terminal) ? null : `${bound.app} (gone)`;
  const chosen = terminal !== undefined && (terminal !== null || none !== null);
  const question = replyTo === null ? undefined : thread?.requests.find((request) => request.id === replyTo);
  const answered = replyTo !== null && question?.phase !== 'waiting';
  const tooLong = bytes(draft) > REQUEST_MAX_BYTES;
  const waiting = thread === null ? 0 : waitingRequests(thread.requests);
  const blocked =
    out || offline !== null || offered.session === null || !chosen || answered || tooLong || draft.trim() === '';

  const send = (): void => {
    if (blocked || offered.session === null || terminal === undefined) return;
    store.send(space, panel, terminal, offered.session);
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
          <button type="button" onClick={() => void navigator.clipboard?.writeText(draft).catch(() => undefined)}>
            Copy text
          </button>
        </div>
      ) : (
        <>
          <div className="request-buttons">
            <AgentSelect
              space={offered}
              value={terminal}
              none={none}
              disabled={out}
              onChoose={(choice) => store.choose(space, panel, choice)}
            />
            <button
              type="button"
              data-testid="thread-send"
              aria-disabled={blocked ? 'true' : undefined}
              title={offline ?? undefined}
              onClick={send}
            >
              Send
            </button>
            <span className="request-hint">{isMacPlatform() ? `${shortcutLabel('↩')} sends` : 'Ctrl+Enter sends'}</span>
          </div>
          {terminal === null && none !== null && <p className="request-note">The request waits until an agent is chosen.</p>}
          {typeof terminal === 'string' && waiting > 0 && (
            <p className="request-note">
              Also sends {waiting} waiting {waiting === 1 ? 'request' : 'requests'}
            </p>
          )}
          {answered && <p className="request-note">That question was already answered.</p>}
          {tooLong && <p className="request-error">Too long: at most {REQUEST_MAX_BYTES} bytes.</p>}
        </>
      )}
    </div>
  );
}

interface RequestThreadProps extends AskProps {
  /** The panel's title, for the names screen readers hear. */
  title: string;
  /** Why the host can't be reached now, or `null`. */
  offline: string | null;
  /** The line carries its own Ask button and is always drawn, where there is no tile bar. */
  asks?: boolean;
}

export function RequestThread({ threads, space, panel, title, offline, asks = false }: RequestThreadProps) {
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
          <p className="request-summary" data-testid="thread-summary">
            {first?.view.spinner === true && <span className="request-spinner" aria-hidden="true" />}
            {/* Only the state is announced: what an agent wrote is read when the user goes to it. */}
            <span role="status" data-testid="thread-state">
              <strong>{first?.view.label}</strong>
            </span>
            {/* The open list says the rest right below. */}
            {!expanded && first !== undefined && first.view.note !== null && (
              <span className="request-note">{first.view.note}</span>
            )}
            {more > 0 && <span className="request-note">+{more} more</span>}
          </p>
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
        <ul className="request-list" aria-label="Requests">
          {rows.map(({ request, view }) => (
            <Row
              key={request.id}
              request={request}
              view={view}
              thread={thread}
              entry={entry}
              space={offered}
              onAnswer={() => store.open(space, panel, startingChoice(thread, offered), request.id)}
              onChoose={(choice) => store.chooseRow(space, panel, request.id, choice)}
              onAct={(button, terminal) => {
                if (offered.session === null) return;
                if (button.action === 'close') {
                  store.act(space, panel, { type: 'close', id: request.id }, offered.session);
                } else if (terminal !== undefined) {
                  const requests = button.action === 'send_again' ? [request.id] : [];
                  store.act(space, panel, { type: 'send', requests, terminal }, offered.session);
                }
              }}
            />
          ))}
        </ul>
      )}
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
          onLeftFocused={() => {
            leftFocused.current = section.current === null ? null : ownerOf(section.current);
          }}
        />
      )}
    </section>
  );
}
