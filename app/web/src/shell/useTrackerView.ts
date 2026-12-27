import { useEffect, useMemo, useReducer } from 'react';
import type { HostView } from '../model/hosts';
import { type IdleSince, type TrackerView, trackerView } from '../model/tracker';
import { useUnansweredTick } from '../panels/RequestThread';
import { useNow } from '../panels/useNow';

const NEVER_IDLE: IdleSince = () => undefined;

/** How often the times of postponed items are looked at, as the Dock's thread does (dock.rs). */
export const DUE_LOOK_MS = 10_000;

/**
 * Which of these times are still to come, read again as each comes and every `DUE_LOOK_MS`: a
 * timer stands still while the Mac sleeps, and the clock can be set.
 */
function useStillToCome(times: readonly number[], now: () => number): string {
  const read = (at: number) => times.map((until) => (until > at ? '1' : '0')).join('');
  const drawn = times.length === 0 ? '' : read(now());
  const [looked, look] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    if (times.length === 0) return;
    // One may have come while this was drawn. One reading for both, or it can come between them.
    const at = now();
    if (read(at) !== drawn) {
      look();
      return;
    }
    const next = Math.min(DUE_LOOK_MS, ...times.map((until) => until - at).filter((wait) => wait > 0));
    const timer = setTimeout(look, next);
    return () => clearTimeout(timer);
  });
  // A look that finds nothing new draws the hook's user again, and the view is kept.
  void looked;
  return drawn;
}

/** The Tracker's rows as they stand now. */
export function useTrackerView(
  hosts: readonly HostView[],
  now: () => number = Date.now,
  idleSince: IdleSince = NEVER_IDLE,
): TrackerView {
  // With nothing to show the clock isn't read: the whole window draws this.
  const some = hosts.some((host) => (host.tracker ?? []).length > 0 || (host.questions ?? []).length > 0);
  const minute = useNow(now, some);
  // A started item says "No answer yet" once its agent has been idle for long enough.
  const tick = useUnansweredTick(hosts.flatMap((host) => (host.tracker ?? []).map((item) => ({
    idleSinceMs: item.start === null || item.owner === null ? undefined : idleSince(host, item.owner.terminal, item),
  }))));
  const due = useStillToCome(hosts.flatMap((host) => (host.tracker ?? []).flatMap((item) => item.postponedUntilMs ?? [])), now);
  // Kept while only something else in the window changes: a long list takes some milliseconds.
  return useMemo(() => trackerView(hosts, some ? now() : 0, idleSince), [hosts, now, idleSince, some, minute, tick, due]);
}
