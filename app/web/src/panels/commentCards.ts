/** What the cards of a panel's comments say and do, whatever the comments are on. */
import { useCallback, useMemo, useRef, useSyncExternalStore } from 'react';
import type { DecimalU64, HostId } from '../model/ids';
import {
  type CommentAnchor, type CommentBox, type PanelRequest, type PanelThread, type PanelThreads, type PickedBy, type RequestView,
  type ThreadControls, type ThreadEntry, type ThreadSpace,
  appName, isUnfinished, requestView, waitingRequests,
} from '../model/panelThreads';
import type { SpaceKey } from '../model/space';
import type { CardAction, CardButton, CommentCard } from '../renderers/view/diffComments';
import {
  alsoSends, dropFirst, listed, openBox, picked as stillThere, startingChoice, terminalsFor, useUnansweredTick,
} from './RequestThread';

/** The agent drafts go to: the box's pick, else where a pick would start. `null` and `undefined` name none. */
const agentFor = (entry: Pick<ThreadEntry, 'choice' | 'thread'>, space: ThreadSpace) =>
  stillThere(entry.choice ?? startingChoice(entry.thread, space), space, entry.thread);

/** A card has no select, so a send that needs an agent picked goes to the list, which has one. */
const CHOOSE = { action: 'show', label: 'Choose an agent' } as const;

/** What a send from a card says it takes along: the thread's other waiting requests. */
function alsoOn(buttons: readonly CardButton[], others: readonly PanelRequest[]): { also?: string } {
  const sends = buttons.some(({ action }) => action === 'send' || action === 'send_again' || action === 'send_draft');
  const waiting = waitingRequests(others);
  return sends && waiting > 0 ? { also: alsoSends(waiting) } : {};
}

function requestCard<A extends CommentAnchor>(request: PanelRequest, anchor: A, view: RequestView, thread: PanelThread): CommentCard<A> {
  const buttons = dropFirst(view.buttons).map((button): CardButton => (
    view.agentSelect && (button.action === 'send' || button.action === 'send_again') ? CHOOSE : {
      ...button, title: button.action === 'close' ? "The agent isn't stopped" : undefined,
    }));
  const last = [...request.messages].reverse().find((message) => message.from === 'agent');
  const finished = !isUnfinished(request);
  return {
    id: request.id,
    anchor,
    text: request.messages.find((message) => message.from === 'user')?.text ?? '',
    label: view.label,
    said: last === undefined ? null : { by: appName(last.by), text: last.text },
    note: view.note === last?.text ? null : view.note,
    buttons,
    ...alsoOn(buttons, thread.requests.filter((other) => other.id !== request.id)),
    finished,
    waiting: request.phase === 'waiting',
  };
}

/** The comments of the thread that `isOn` takes, each as a card, in the order they were written. */
function cardsOf<A extends CommentAnchor>(
  thread: PanelThread, entry: ThreadEntry, space: ThreadSpace, isOn: (anchor: CommentAnchor) => anchor is A,
): CommentCard<A>[] {
  const terminal = agentFor(entry, space);
  const agent = space.agents.find(({ id }) => id === terminal)?.name;
  const now = Date.now();
  return [
    ...thread.drafts.flatMap((draft): CommentCard<A>[] => {
      const { anchor } = draft;
      if (!isOn(anchor)) return [];
      const buttons: CardButton[] = [
        { action: 'edit', label: 'Edit' },
        { action: 'remove', label: 'Delete' },
        agent === undefined ? CHOOSE : { action: 'send_draft', label: `Send to ${agent}` },
      ];
      return [{
        id: draft.id, anchor, text: draft.text, label: 'Not sent', said: null, note: null,
        buttons, ...alsoOn(buttons, thread.requests), finished: false, waiting: false,
      }];
    }),
    ...thread.requests.flatMap((request) => (request.anchor === null || !isOn(request.anchor) || request.phase === 'closed' ? []
      : [requestCard(request, request.anchor,
        requestView(request, thread, terminalsFor(space, entry, request.id), now), thread)])),
  ].sort((a, b) => Number(a.id) - Number(b.id));
}

const NO_CARDS: readonly never[] = [];
const NO_TERMINALS: ThreadSpace['terminals'] = [];

export interface CommentCards<S, A extends CommentAnchor> {
  space: SpaceKey;
  store: S | undefined;
  /** The comment the open box is on. */
  box: CommentBox | null | undefined;
  /** Comments can be written and sent now. */
  online: boolean;
  /** An action of the thread is out. */
  out: boolean;
  cards: readonly CommentCard<A>[];
  act: (id: DecimalU64, action: CardAction) => void;
  /** Opens the box on what was picked. */
  pickOn: (anchor: A, by: PickedBy, extended: boolean, text?: string) => void;
}

/** The cards of the comments on a panel that `isOn` takes, and what their buttons do. `isOn` never changes. */
export function useCommentCards<S extends ThreadControls, A extends CommentAnchor>(
  threads: PanelThreads<S> | undefined,
  hostId: HostId,
  path: string,
  panel: string,
  connected: boolean,
  isOn: (anchor: CommentAnchor | null) => anchor is A,
): CommentCards<S, A> {
  const space = useMemo(() => ({ hostId, path }), [hostId, path]);
  const store = threads?.store;
  const subscribe = useCallback((listener: () => void) => store?.subscribe(listener) ?? (() => {}), [store]);
  const entry = () => store?.entry(space, panel);
  // Only what is drawn here, so that typing in the box redraws no panel.
  const box = useSyncExternalStore(subscribe, () => {
    const now = entry();
    return now?.open === true ? now.comment : null;
  });
  const thread = useSyncExternalStore(subscribe, () => entry()?.thread ?? null);
  const choice = useSyncExternalStore(subscribe, () => entry()?.choice);
  const out = useSyncExternalStore(subscribe, () => entry()?.out === true);
  // Read as something is picked, so that a new agent or session redraws no panel.
  const offered = useRef(threads);
  offered.current = threads;
  const now = threads?.space(space);
  const online = connected && now?.session != null;

  const commented = thread !== null && [...thread.drafts, ...thread.requests].some((comment) => isOn(comment.anchor));
  useUnansweredTick(commented && now !== undefined
    ? thread.requests.flatMap((request) => terminalsFor(now, entry()!, request.id)) : NO_TERMINALS);
  // A card is the same object until something it shows changes, so a push draws again only that one.
  const drawn = useRef<{ cards: readonly CommentCard<A>[]; seen: ReadonlyMap<DecimalU64, string> }>({ cards: NO_CARDS, seen: new Map() });
  if (!commented || now === undefined) drawn.current = { cards: NO_CARDS, seen: new Map() };
  else {
    const before = drawn.current;
    const old = new Map(before.cards.map((card) => [card.id, card]));
    const seen = new Map<DecimalU64, string>();
    const cards = cardsOf(thread, { ...entry()!, choice: choice ?? null }, now, isOn).map((card) => {
      const text = JSON.stringify(card);
      seen.set(card.id, text);
      return before.seen.get(card.id) === text ? old.get(card.id)! : card;
    });
    if (cards.length !== before.cards.length || cards.some((card, at) => card !== before.cards[at])) drawn.current = { cards, seen };
  }
  const pickOn = useCallback((anchor: A, by: PickedBy, extended: boolean, text?: string) => {
    const current = offered.current;
    if (current === undefined) return;
    const at = current.space(space);
    const choice = startingChoice(current.store.entry(space, panel).thread, at);
    current.store.pick(space, panel, anchor, by, extended, choice, at.session, text);
  }, [panel, space]);
  const act = useCallback((id: DecimalU64, action: CardAction) => {
    const current = offered.current;
    if (current === undefined) return;
    const { store: to } = current;
    const at = current.space(space);
    const held = to.entry(space, panel);
    const draft = held.thread?.drafts.find((each) => each.id === id);
    if (action === 'show') to.showRow(space, panel, id, listed(held.thread));
    else if (at.session === null) return;
    else if (action === 'answer') openBox(current, space, panel, id);
    else if (action === 'close' || action === 'remove') void to.act(space, panel, { type: action, id }, at.session);
    else if (action === 'edit') {
      if (draft !== undefined) to.edit(space, panel, draft, startingChoice(held.thread, at), at.session);
    } else if (action === 'send_draft') {
      const terminal = agentFor(held, at);
      if (terminal != null) void to.sendDrafts(space, panel, [id], terminal, at.session);
    } else {
      // What a card sends goes to the agent the thread has. Any other pick is the list's.
      const terminal = held.thread?.agent?.terminal;
      if (terminal === undefined) return;
      void to.act(space, panel, { type: 'send', requests: action === 'send_again' ? [id] : [], terminal }, at.session);
    }
  }, [panel, space]);
  return { space, store, box, online, out, cards: drawn.current.cards, act, pickOn };
}
