/**
 * A panel's request thread (#378): one line that says how the newest request stands, the list
 * behind it and the box that asks. Nothing here opens or takes the focus but by the user's click.
 * What the user and the agent wrote is drawn as plain text, never as markup.
 */
import { type KeyboardEvent, useEffect, useReducer, useRef } from 'react';
import type { TermId } from '../model/ids';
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
import {
  type PanelThreads,
  type ThreadChoice,
  type ThreadEntry,
  type ThreadSpace,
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
  onChoose: (choice: ThreadChoice) => void;
}

function Row({ request, view, thread, entry, space, onAnswer, onAct, onChoose }: RowProps) {
  const bound = thread.agent?.terminal;
  const picks = view.agentSelect;
  const off = view.disabled || entry.out;
  const last = request.messages.at(-1)?.text;
  return (
    <li className="request-row" data-testid="thread-request">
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
          {picks && (
            <AgentSelect
              space={space}
              value={entry.choice === null ? undefined : (picked(entry.choice, space) ?? undefined)}
              none={null}
              disabled={off}
              onChoose={onChoose}
            />
          )}
          {view.buttons.map((button) => {
            const sends = button.action === 'send' || button.action === 'send_again';
            const terminal = sends ? (picks ? (picked(entry.choice, space) ?? undefined) : bound) : undefined;
            const blocked = off || (sends && terminal === undefined);
            return (
              <button
                key={button.action}
                type="button"
                className={button.action === 'close' ? 'request-close' : undefined}
                aria-label={button.action === 'close' ? 'Close request' : undefined}
                aria-disabled={blocked ? 'true' : undefined}
                title={view.disabled ? (view.note ?? undefined) : undefined}
                onClick={() => {
                  if (blocked) return;
                  if (button.action === 'answer') onAnswer();
                  else onAct(button, terminal);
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
  /** Whether the list, and so the question being answered, is drawn above. */
  listed: boolean;
}

function Box({ threads, space, panel, title, entry, offered, offline, listed }: BoxProps) {
  const { store } = threads;
  const field = useRef<HTMLTextAreaElement>(null);
  const { thread, draft, replyTo, out } = entry;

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
    if (event.key !== 'Enter' || !(event.metaKey || event.ctrlKey) || event.nativeEvent.isComposing) return;
    event.preventDefault();
    if (!event.repeat) send();
  };

  return (
    <div className="request-box">
      <p className="request-note">
        {replyTo === null ? 'New request' : 'Your answer'}
        {!listed && question !== undefined && !answered &&
          ` to: ${[...question.messages].reverse().find((m) => m.from === 'agent')?.text ?? ''}`}
      </p>
      <textarea
        ref={field}
        rows={2}
        data-testid="thread-text"
        aria-label={replyTo === null ? `Request about ${title}` : `Answer about ${title}`}
        placeholder={replyTo === null ? 'Ask about this panel' : 'Your answer'}
        value={draft}
        readOnly={out}
        onChange={(event) => store.setDraft(space, panel, event.target.value)}
        onKeyDown={onKeyDown}
      />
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
          title={offline ?? 'Cmd+Enter'}
          onClick={send}
        >
          Send
        </button>
      </div>
      {terminal === null && none !== null && <p className="request-note">The request waits until an agent is chosen.</p>}
      {typeof terminal === 'string' && waiting > 0 && (
        <p className="request-note">
          Also sends {waiting} waiting {waiting === 1 ? 'request' : 'requests'}
        </p>
      )}
      {answered && <p className="request-note">That question was already answered.</p>}
      {tooLong && <p className="request-error">Too long: at most {REQUEST_MAX_BYTES} bytes.</p>}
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
  const { thread, open, expanded } = entry;
  const terminals = offered.terminals.map((terminal) =>
    terminal.idleSinceMs === undefined
      ? terminal
      : { ...terminal, idleSinceMs: Math.max(terminal.idleSinceMs, entry.changedAt) },
  );
  useUnansweredTick(terminals);

  const off = offline ?? (offered.session === null ? NOT_LIVE : null);
  const now = Date.now();
  const shown: Shown[] = thread === null
    ? []
    : thread.requests.map((request) => ({ request, view: requestView(request, thread, terminals, now, off) }));
  // A row that may have been typed already (Send again) waits for the user's own pick.
  const picks = shown.some(({ view }) => view.agentSelect && view.buttons.some((b) => b.action === 'send'));

  // A held request's select starts where the box's does, and from then on changes only by the user's pick.
  useEffect(() => {
    if (picks && expanded && entry.choice === null) store.choose(space, panel, startingChoice(thread, offered));
  });

  if (!asks && !open && shown.length === 0) return null;

  const { first, more } = summaryOf(shown);
  const onKeyDown = (event: KeyboardEvent<HTMLElement>): void => {
    if (event.key !== 'Escape' || !open || event.nativeEvent.isComposing) return;
    event.preventDefault();
    event.stopPropagation();
    store.close(space, panel);
    event.currentTarget.closest('.tile, .records-modal')?.querySelector<HTMLElement>('[data-ask]')?.focus();
  };

  return (
    <section
      className="request-thread"
      data-testid="request-thread"
      aria-label={`Requests on ${title}`}
      onKeyDown={onKeyDown}
    >
      <div className="request-line">
        <p className="request-summary" role="status" data-testid="thread-summary">
          {first !== undefined && (
            <>
              <Status view={first.view} />
              {/* The open list says the rest right below. */}
              {!expanded && first.view.note !== null && <span className="request-note">{first.view.note}</span>}
              {!expanded && more > 0 && <span className="request-note">+{more} more</span>}
            </>
          )}
        </p>
        {shown.length > 0 && (
          <button
            type="button"
            aria-label={expanded ? 'Hide requests' : 'Show requests'}
            aria-expanded={expanded}
            onClick={() => store.toggle(space, panel)}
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
      {entry.error !== null && (
        <p className="request-error" role="alert">
          {entry.error}
        </p>
      )}
      {expanded && thread !== null && (
        <ul className="request-list" aria-label="Requests">
          {listed(shown).map(({ request, view }) => (
            <Row
              key={request.id}
              request={request}
              view={view}
              thread={thread}
              entry={entry}
              space={offered}
              onAnswer={() => store.open(space, panel, startingChoice(thread, offered), request.id)}
              onChoose={(choice) => store.choose(space, panel, choice)}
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
      {open && (
        <Box
          threads={threads}
          space={space}
          panel={panel}
          title={title}
          entry={entry}
          offered={offered}
          offline={offline}
          listed={expanded}
        />
      )}
    </section>
  );
}
