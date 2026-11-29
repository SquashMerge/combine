import { useCallback, useEffect, useRef, useState } from 'react';
import {
  type AgentNotice,
  NO_BASELINE,
  NO_SEEN,
  type NoticeBaseline,
  type Seen,
  addNotices,
  keepLiveNotices,
  markSeen,
  observeAgents,
  pruneSeen,
} from '../model/agent';
import type { HostsSnapshot } from '../model/hosts';

export interface AgentStatus {
  notices: readonly AgentNotice[];
  dismiss: (key: string) => void;
  /** This client has looked at the terminal: its `done` is marked seen and its notice goes. */
  viewed: (key: string) => void;
  seen: Seen;
}

/**
 * The client's own view of agent status: the notices raised by transitions into blocked or
 * error, and which `done` turns have been viewed. All of it is in memory and goes with the
 * window. `shownKey` is the terminal in the focused tile, if any.
 */
export function useAgentStatus(snapshot: HostsSnapshot | null, shownKey: string | null): AgentStatus {
  const [focused, setFocused] = useState(() => document.hasFocus());
  const [notices, setNotices] = useState<readonly AgentNotice[]>([]);
  const [seen, setSeen] = useState<Seen>(NO_SEEN);
  const baseline = useRef<NoticeBaseline>(NO_BASELINE);
  const snapshotRef = useRef(snapshot);
  const shownRef = useRef(shownKey);
  const focusedRef = useRef(focused);
  snapshotRef.current = snapshot;
  shownRef.current = shownKey;
  focusedRef.current = focused;

  useEffect(() => {
    const on = (): void => setFocused(true);
    const off = (): void => setFocused(false);
    window.addEventListener('focus', on);
    window.addEventListener('blur', off);
    return () => {
      window.removeEventListener('focus', on);
      window.removeEventListener('blur', off);
    };
  }, []);

  useEffect(() => {
    if (snapshot === null) return;
    const result = observeAgents(
      baseline.current,
      snapshot,
      (key) => focusedRef.current && shownRef.current === key,
    );
    baseline.current = result.baseline;
    setNotices((current) => addNotices(keepLiveNotices(current, snapshot), result.fired));
    setSeen((current) => pruneSeen(current, snapshot));
  }, [snapshot]);

  const viewed = useCallback((key: string) => {
    const latest = snapshotRef.current;
    if (latest !== null) setSeen((current) => markSeen(current, latest, key));
    setNotices((current) =>
      current.some((notice) => notice.key === key)
        ? current.filter((notice) => notice.key !== key)
        : current,
    );
  }, []);

  const dismiss = useCallback(
    (key: string) => setNotices((current) => current.filter((notice) => notice.key !== key)),
    [],
  );

  useEffect(() => {
    if (focused && shownKey !== null) viewed(shownKey);
  }, [snapshot, shownKey, focused, viewed]);

  return { notices, dismiss, viewed, seen };
}
