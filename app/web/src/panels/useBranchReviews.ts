/** The view behind Reviews in a Local changes panel: its result, read and bound, and what the bar says of it. */
import { useCallback, useEffect, useState } from 'react';
import type { PanelPort } from '../ipc/port';
import { REVIEWS_PANEL } from '../model/builtInPanels';
import type { DecimalU64, HostId } from '../model/ids';
import type { ChangesReviews } from '../model/panels';
import { bindView, type BoundDiff, type BoundNode } from '../renderers/view/binder';
import { joinReviews, reviewsOf } from '../renderers/view/reviewThreads';

export type ReviewsState =
  | { kind: 'reading' }
  | { kind: 'approval' }
  | { kind: 'failed'; reason: string | null }
  /** `pull` is the pull request's page, as far as a thread's link tells it. */
  | { kind: 'shown'; open: number; pull: { url: string; number: string } | null };

type ReviewsPort = Pick<PanelPort, 'fetchKind' | 'fetchResult'>;

interface Read {
  tree: BoundNode | null;
  /** The records as text: a run that read the same draws nothing again. */
  text: string;
}

// The host keeps one waiting fetch of a panel, and every Local changes panel of a space asks for
// the same one, so they share it.
const reading = new WeakMap<ReviewsPort, Map<string, Promise<Read>>>();

function read(port: ReviewsPort, hostId: HostId, space: string, resultId: DecimalU64, kind: string): Promise<Read> {
  let flights = reading.get(port);
  if (flights === undefined) reading.set(port, flights = new Map());
  const key = JSON.stringify([hostId, space, resultId, kind]);
  let flight = flights.get(key);
  if (flight !== undefined) return flight;
  flight = Promise.all([port.fetchKind(hostId, kind), port.fetchResult(hostId, space, REVIEWS_PANEL, resultId, false)])
    .then(([definition, content]): Read => {
      if (content.resultId !== resultId) throw new Error('The result reply did not match the reviews asked for.');
      const { records } = content.result;
      const bound = bindView(definition['view'], records, { now_ms: Date.now(), zone: () => 0 }, true);
      if (!bound.ok) throw new Error('The review threads could not be read.');
      return { tree: bound.tree, text: JSON.stringify(records) };
    })
    .finally(() => flights.delete(key));
  flights.set(key, flight);
  return flight;
}

const pullOf = (thread: string | undefined): { url: string; number: string } | null => {
  const url = thread?.replace(/#.*$/s, '');
  const number = url === undefined ? undefined : /\/pull\/(\d+)$/.exec(url)?.[1];
  return number === undefined ? null : { url: url!, number };
};

const filesOf = (tree: BoundNode | null): (BoundDiff | null)[] => (tree?.node !== 'list' ? []
  : tree.items.map(({ item }) => (item.node === 'diff' ? item : null)));

/**
 * `on` while the space names a view for Reviews and the panel has a bar. The threads drawn last
 * stay while the host is away, and go as soon as it says the view has no result.
 */
export function useBranchReviews(
  port: ReviewsPort, hostId: HostId, space: string, announced: ChangesReviews | null, connected: boolean, on: boolean,
): { join: ((complete: boolean) => (tree: BoundNode | null) => BoundNode | null) | undefined; state: ReviewsState | null } {
  const view = announced?.view ?? null;
  const announcement = view?.state === 'untrusted' ? null : view?.plugin.announcement ?? null;
  const resultId = announcement?.resultId ?? null;
  const kind = view?.plugin.kind?.hash ?? null;
  const [held, setHeld] = useState<Read | null>(null);
  const [unread, setUnread] = useState<{ resultId: DecimalU64; reason: string } | null>(null);
  const gone = !on || (connected && resultId === null);
  if (gone && held !== null) setHeld(null);

  useEffect(() => {
    if (!on || !connected || resultId === null || kind === null) return;
    let wanted = true;
    read(port, hostId, space, resultId, kind).then(
      (next) => {
        if (!wanted) return;
        setUnread(null);
        setHeld((old) => (old?.text === next.text ? old : next));
      },
      (cause: unknown) => {
        if (wanted) setUnread({ resultId, reason: cause instanceof Error ? cause.message : String(cause) });
      },
    );
    return () => { wanted = false; };
  }, [connected, hostId, kind, on, port, resultId, space]);

  const tree = gone ? null : held?.tree ?? null;
  const join = useCallback(
    (complete: boolean) => (own: BoundNode | null) => joinReviews(own, tree, complete), [tree],
  );

  const shown = (): ReviewsState => {
    const files = filesOf(tree);
    const first = files.find((file) => file?.threads?.items.length)?.threads?.items[0];
    return { kind: 'shown', open: reviewsOf(files, true)?.open ?? 0, pull: pullOf(first?.url) };
  };
  const stateNow = (): ReviewsState => {
    if (!connected) return held === null ? { kind: 'reading' } : shown();
    if (announced?.error != null) return { kind: 'failed', reason: announced.error.message };
    if (view === null) return { kind: 'reading' };
    if (view.state === 'untrusted') return { kind: 'approval' };
    if (view.error !== null) return { kind: 'failed', reason: view.error.message };
    if (unread !== null && unread.resultId === resultId) return { kind: 'failed', reason: unread.reason };
    if (announcement !== null && announcement.errors > 0) return { kind: 'failed', reason: null };
    return held === null ? { kind: 'reading' } : shown();
  };

  return { join: tree === null ? undefined : join, state: on ? stateNow() : null };
}
