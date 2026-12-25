/** Comments on the diff a panel draws: what its cards say, and what picking lines and their buttons do. */
import { useCallback, useMemo, useRef, useSyncExternalStore } from 'react';
import type { DecimalU64, HostId } from '../model/ids';
import {
  type DiffAnchor, type DiffSubject, type PanelRequest, type PanelThread, type PanelThreads, type RequestView,
  type ThreadControls, type ThreadEntry, type ThreadSpace, ADDRESS_TEXT, appName, isUnfinished, linesFixed, requestView, waitingRequests,
} from '../model/panelThreads';
import type { SpaceKey } from '../model/space';
import type { CardAction, CardButton, DiffCard, DiffComments, DrawnDiff, GoTo } from '../renderers/view/diffComments';
import { alsoSends, dropFirst, listed, openBox, picked as stillThere, startingChoice, terminalsFor, useUnansweredTick } from './RequestThread';

/** The threads, as a panel that draws a diff uses them. */
export interface DiffThreads extends ThreadControls {
  report: (space: SpaceKey, panel: string, drawn: DrawnDiff | null) => void;
  reach: (space: SpaceKey, panel: string, go: GoTo) => () => void;
}

const NO_CARDS: readonly DiffCard[] = [];
const NO_TERMINALS: ThreadSpace['terminals'] = [];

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

function requestCard(request: PanelRequest, anchor: DiffAnchor, view: RequestView, thread: PanelThread): DiffCard {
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

function cardsOf(thread: PanelThread, entry: ThreadEntry, space: ThreadSpace): DiffCard[] {
  const terminal = agentFor(entry, space);
  const agent = space.agents.find(({ id }) => id === terminal)?.name;
  const now = Date.now();
  return [
    ...thread.drafts.map((draft): DiffCard => {
      const buttons: CardButton[] = [
        { action: 'edit', label: 'Edit' },
        { action: 'remove', label: 'Delete' },
        agent === undefined ? CHOOSE : { action: 'send_draft', label: `Send to ${agent}` },
      ];
      return {
        id: draft.id, anchor: draft.anchor, text: draft.text, label: 'Not sent', said: null, note: null,
        buttons, ...alsoOn(buttons, thread.requests), finished: false, waiting: false,
      };
    }),
    ...thread.requests.flatMap((request) => (request.anchor === null || request.phase === 'closed' ? []
      : [requestCard(request, request.anchor,
        requestView(request, thread, terminalsFor(space, entry, request.id), now), thread)])),
  ].sort((a, b) => Number(a.id) - Number(b.id));
}

/** What lets the panel's drawn diff be commented on; `undefined` where it can't be. */
export function useDiffComments(
  threads: PanelThreads<DiffThreads> | undefined,
  hostId: HostId,
  path: string,
  panel: string,
  subject: DiffSubject | null,
  connected: boolean,
): DiffComments | undefined {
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
  // Read as lines are picked, so that a new agent or session redraws no diff.
  const offered = useRef(threads);
  offered.current = threads;
  const now = threads?.space(space);
  const online = connected && now?.session != null;
  const anchor = box?.anchor;
  const fixed = linesFixed(box);
  const picked = useMemo(() => (anchor === undefined ? null : { anchor, fixed }), [anchor, fixed]);

  const commented = thread !== null && (thread.drafts.length > 0 || thread.requests.some((request) => request.anchor !== null));
  useUnansweredTick(commented && now !== undefined
    ? thread.requests.flatMap((request) => terminalsFor(now, entry()!, request.id)) : NO_TERMINALS);
  // A card is the same object until something it shows changes, so a push draws again only that one.
  const drawn = useRef<{ cards: readonly DiffCard[]; seen: ReadonlyMap<DecimalU64, string> }>({ cards: NO_CARDS, seen: new Map() });
  if (!commented || now === undefined) drawn.current = { cards: NO_CARDS, seen: new Map() };
  else {
    const before = drawn.current;
    const old = new Map(before.cards.map((card) => [card.id, card]));
    const seen = new Map<DecimalU64, string>();
    const cards = cardsOf(thread, { ...entry()!, choice: choice ?? null }, now).map((card) => {
      const text = JSON.stringify(card);
      seen.set(card.id, text);
      return before.seen.get(card.id) === text ? old.get(card.id)! : card;
    });
    if (cards.length !== before.cards.length || cards.some((card, at) => card !== before.cards[at])) drawn.current = { cards, seen };
  }
  const { cards } = drawn.current;

  const report = useCallback((diff: DrawnDiff | null) => store?.report(space, panel, diff), [panel, space, store]);
  const reach = useCallback(
    (go: GoTo) => store?.reach(space, panel, go) ?? (() => {}), [panel, space, store],
  );
  const pick = useMemo((): DiffComments['pick'] => (!online || store === undefined ? undefined : (lines, how) => {
    const at = offered.current!.space(space);
    store.pick(space, panel, lines, how.by, how.extended, startingChoice(store.entry(space, panel).thread, at), at.session);
  }), [online, panel, space, store]);
  const address = useMemo((): DiffComments['address'] => (!online || store === undefined ? undefined : (lines, by) => {
    const at = offered.current!.space(space);
    store.pick(space, panel, lines, by, false, startingChoice(store.entry(space, panel).thread, at), at.session, ADDRESS_TEXT);
  }), [online, panel, space, store]);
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
  return useMemo(
    () => (store === undefined ? undefined : { subject, picked, pick, address, report, reach, cards, cardsOff: !online || out, act }),
    [act, address, cards, online, out, pick, picked, reach, report, store, subject],
  );
}
