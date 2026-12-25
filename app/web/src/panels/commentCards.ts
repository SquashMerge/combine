/** What the cards of a panel's comments say, whatever the comments are on. */
import {
  type CommentAnchor, type PanelRequest, type PanelThread, type RequestView, type ThreadEntry, type ThreadSpace,
  appName, isUnfinished, requestView, waitingRequests,
} from '../model/panelThreads';
import type { CardButton, CommentCard } from '../renderers/view/diffComments';
import { alsoSends, dropFirst, picked as stillThere, startingChoice, terminalsFor } from './RequestThread';

/** The agent drafts go to: the box's pick, else where a pick would start. `null` and `undefined` name none. */
export const agentFor = (entry: Pick<ThreadEntry, 'choice' | 'thread'>, space: ThreadSpace) =>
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
export function cardsOf<A extends CommentAnchor>(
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
