/** The view behind Reviews in a Local changes panel: its result, read and bound, and what the bar says of it. */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { PanelPort } from '../ipc/port';
import { REVIEWS_PANEL } from '../model/builtInPanels';
import type { DecimalU64, HostId } from '../model/ids';
import type { ChangesReviews } from '../model/panels';
import { bindView, type BoundDiff, type BoundNode } from '../renderers/view/binder';
import { openableUrl } from '../model/urls';
import { inFolder, joinReviews, reviewsOf } from '../renderers/view/reviewThreads';

export type ReviewsState =
  | { kind: 'reading' }
  | { kind: 'approval' }
  | { kind: 'failed'; reason: string | null }
  /**
   * `open` counts those in the space's folder and `outside` the open ones that aren't; `partial`
   * says that some weren't loaded. `pull` is the pull request's page, as far as a link tells it.
   */
  | { kind: 'shown'; open: number; outside: number; partial: boolean; pull: { url: string; number: string } | null };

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
  const url = openableUrl(thread?.replace(/#.*$/s, '') ?? null);
  const number = url === null ? undefined : /\/pull\/([1-9]\d{0,9})$/.exec(url)?.[1];
  return number === undefined ? null : { url: url!, number };
};

const filesOf = (tree: BoundNode | null): (BoundDiff | null)[] => (tree?.node !== 'list' ? []
  : tree.items.map(({ item }) => (item.node === 'diff' ? item : null)));

/** The threads drawn last, and what they were read for. */
interface Held extends Read {
  hostId: HostId;
  space: string;
  reference: string;
  /** The one the local changes were last read on when the view was; undefined before a read of them. */
  branch: string | null | undefined;
  /** The host has been away since: they stay until the new watch has a result or says why not. */
  away: boolean;
}

/** The local changes the threads go on; no `branch` while none are drawn. */
export interface LocalFolder {
  branch: string | null | undefined;
  /** The branch of the newest read, which may not be drawn yet. The view is run for it. */
  listedBranch: string | null | undefined;
  prefix: string;
  /** What they are compared with may already hold what the reviewers saw. */
  strict: boolean;
}

/**
 * `chosen` is the view the space names for Reviews, empty while it is off or the panel has no bar,
 * and null while the settings aren't known. Only the threads of that view, this space and the branch
 * drawn are drawn. They stay while the host is away, as the diff does, and until the view has a new
 * result once it is back. A read of them that fails takes them.
 */
export function useBranchReviews(
  port: ReviewsPort, hostId: HostId, space: string, announced: ChangesReviews | null, connected: boolean,
  chosen: string | null, { branch, listedBranch, prefix, strict }: LocalFolder,
): {
  join: ((complete: boolean) => (tree: BoundNode | null) => BoundNode | null) | undefined;
  state: ReviewsState | null;
  reference: string | null;
} {
  const view = announced?.view ?? null;
  const reference = view?.plugin.reference ?? null;
  const announcement = view?.state === 'untrusted' ? null : view?.plugin.announcement ?? null;
  const resultId = announcement?.resultId ?? null;
  const kind = view?.plugin.kind?.hash ?? null;
  const [held, setHeld] = useState<Held | null>(null);
  const [unread, setUnread] = useState<{ resultId: DecimalU64; reason: string } | null>(null);
  const failed = announced?.error != null || (view !== null && view.error !== null)
    || (announcement !== null && announcement.errors > 0);
  const unreadable = unread !== null && unread.resultId === resultId;
  const off = chosen === '';
  const gone = held !== null && (off || held.hostId !== hostId || held.space !== space
    || (chosen !== null && held.reference !== chosen)
    || (connected && (failed || unreadable || view?.state === 'untrusted'
      || (resultId === null && !held.away) || (held.reference !== reference && !(held.away && reference === null)))));
  if (gone) setHeld(null);
  else if (held !== null && !connected && !held.away) setHeld({ ...held, away: true });
  else if (held !== null && held.branch === undefined && listedBranch !== undefined) {
    setHeld({ ...held, branch: listedBranch });
  }

  const readOn = useRef(listedBranch);
  useLayoutEffect(() => {
    readOn.current = listedBranch;
  }, [listedBranch]);

  useEffect(() => {
    if (off || !connected || failed || resultId === null || kind === null || reference === null) return;
    let wanted = true;
    const on = readOn.current;
    read(port, hostId, space, resultId, kind).then(
      (next) => {
        if (!wanted) return;
        setUnread(null);
        setHeld((old) => {
          const same = old !== null && old.text === next.text;
          if (same && old.hostId === hostId && old.space === space && old.reference === reference && old.branch === on
            && !old.away) {
            return old;
          }
          return { ...next, tree: same ? old.tree : next.tree, hostId, space, reference, branch: on, away: false };
        });
      },
      (cause: unknown) => {
        if (wanted) setUnread({ resultId, reason: cause instanceof Error ? cause.message : String(cause) });
      },
    );
    return () => { wanted = false; };
  }, [connected, failed, hostId, kind, off, port, reference, resultId, space]);

  const drawn = gone || held === null || (branch !== undefined && held.branch !== undefined && held.branch !== branch)
    ? null : held;
  const raw = drawn?.tree ?? null;
  const folder = useMemo(() => inFolder(raw, prefix), [raw, prefix]);
  const join = useCallback(
    (complete: boolean) => (own: BoundNode | null) => joinReviews(own, folder.tree, complete, strict),
    [folder, strict],
  );

  const shown = (): ReviewsState => {
    const files = filesOf(raw);
    const all = reviewsOf(files, true);
    const first = files.find((file) => file?.threads?.items.length)?.threads?.items[0];
    return {
      kind: 'shown', open: reviewsOf(filesOf(folder.tree), true)?.open ?? 0, outside: folder.outside,
      partial: all !== undefined && all.total > all.loaded, pull: pullOf(first?.url),
    };
  };
  const stateNow = (): ReviewsState | null => {
    if (off || (chosen === null && held === null && announced === null)) return null;
    if (!connected) return drawn === null ? { kind: 'reading' } : shown();
    if (announced?.error != null) return { kind: 'failed', reason: announced.error.message };
    if (view === null) return drawn === null ? { kind: 'reading' } : shown();
    if (view.state === 'untrusted') return { kind: 'approval' };
    if (view.error !== null) return { kind: 'failed', reason: view.error.message };
    if (unreadable) return { kind: 'failed', reason: unread.reason };
    if (announcement !== null && announcement.errors > 0) return { kind: 'failed', reason: null };
    return drawn === null ? { kind: 'reading' } : shown();
  };

  return {
    join: folder.tree === null ? undefined : join, state: stateNow(), reference: drawn?.reference ?? reference,
  };
}
