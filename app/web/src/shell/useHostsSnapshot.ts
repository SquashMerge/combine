import { useCallback, useEffect, useRef, useState } from 'react';
import type { HostsSnapshot } from '../model/hosts';
import { compareDecimalU64 } from '../model/ids';
import type { HostsPort } from '../ipc/port';

export interface HostsSnapshotState {
  snapshot: HostsSnapshot | null;
  error: string | null;
  /** The newest snapshot accepted, even one React hasn't rendered yet. */
  currentSnapshot: () => HostsSnapshot | null;
}

export function useHostsSnapshot(port: HostsPort): HostsSnapshotState {
  const [snapshot, setSnapshot] = useState<HostsSnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Written as each snapshot is accepted, before React renders it.
  const latest = useRef<HostsSnapshot | null>(null);
  const currentSnapshot = useCallback(() => latest.current, []);

  useEffect(() => {
    let active = true;
    let unsubscribe: (() => void) | null = null;

    const apply = (next: HostsSnapshot): void => {
      if (!active) return;
      const current = latest.current;
      if (current !== null && compareDecimalU64(next.revision, current.revision) <= 0) return;
      latest.current = next;
      setSnapshot(next);
    };

    const fail = (cause: unknown): void => {
      if (active) setError(cause instanceof Error ? cause.message : String(cause));
    };

    const start = async (): Promise<void> => {
      const stop = await port.onSnapshot(apply, fail);
      if (active) unsubscribe = stop;
      else stop();
      apply(await port.getSnapshot());
    };

    start().catch(fail);

    return () => {
      active = false;
      unsubscribe?.();
    };
  }, [port]);

  return { snapshot, error, currentSnapshot };
}
