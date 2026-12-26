import { useMemo } from 'react';
import type { HostView } from '../model/hosts';
import { type IdleSince, type TrackerView, trackerView } from '../model/tracker';
import { useUnansweredTick } from '../panels/RequestThread';
import { useNow } from '../panels/useNow';

const NEVER_IDLE: IdleSince = () => undefined;

/** The Tracker's rows as they stand now. */
export function useTrackerView(
  hosts: readonly HostView[],
  now: () => number = Date.now,
  idleSince: IdleSince = NEVER_IDLE,
): TrackerView {
  const minute = useNow(now, hosts.some((host) => (host.tracker ?? []).length > 0 || (host.questions ?? []).length > 0));
  // A started item says "No answer yet" once its agent has been idle for long enough.
  const tick = useUnansweredTick(hosts.flatMap((host) => (host.tracker ?? []).map((item) => ({
    idleSinceMs: item.start === null || item.owner === null ? undefined : idleSince(host, item.owner.terminal, item),
  }))));
  // Kept while only something else in the window changes: a long list takes some milliseconds.
  return useMemo(() => trackerView(hosts, now(), idleSince), [hosts, now, idleSince, minute, tick]);
}
