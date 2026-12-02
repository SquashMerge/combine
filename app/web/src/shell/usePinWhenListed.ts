import { useCallback, useEffect, useRef, useState } from 'react';
import { findSpace } from '../model/autoOpen';
import type { HostsSnapshot } from '../model/hosts';
import type { TermId } from '../model/ids';
import { type SpaceKey, spaceKeyId } from '../model/space';

const PIN_TIMEOUT_MS = 10_000;

/** A terminal just started for a tile, waiting for the host to list it. */
export interface PendingPin {
  space: SpaceKey;
  tile: string;
  terminal: TermId;
}

export type PinWhenListed = (pin: PendingPin) => void;

function pinKey(pin: PendingPin): string {
  return `${spaceKeyId(pin.space)}/${pin.terminal}`;
}

/**
 * Holds each started terminal until the snapshot lists it in its space, then calls `onListed` once.
 * A pin the host never lists is dropped after 10 s, so a terminal that shows up much later changes nothing.
 */
export function usePinWhenListed(
  snapshot: HostsSnapshot | null,
  onListed: (pin: PendingPin) => void,
): PinWhenListed {
  const [pending, setPending] = useState<ReadonlyMap<string, PendingPin>>(new Map());
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>());
  const latest = useRef(onListed);
  latest.current = onListed;

  const drop = useCallback((key: string) => {
    clearTimeout(timers.current.get(key));
    timers.current.delete(key);
    setPending((current) => {
      if (!current.has(key)) return current;
      const next = new Map(current);
      next.delete(key);
      return next;
    });
  }, []);

  const pinWhenListed = useCallback<PinWhenListed>(
    (pin) => {
      const key = pinKey(pin);
      clearTimeout(timers.current.get(key));
      timers.current.set(key, setTimeout(() => drop(key), PIN_TIMEOUT_MS));
      setPending((current) => new Map(current).set(key, pin));
    },
    [drop],
  );

  useEffect(() => {
    const open = timers.current;
    return () => {
      for (const timer of open.values()) clearTimeout(timer);
      open.clear();
    };
  }, []);

  useEffect(() => {
    if (snapshot === null) return;
    for (const [key, pin] of pending) {
      const space = findSpace(snapshot, pin.space);
      if (space === undefined || !space.terminals.some((terminal) => terminal.id === pin.terminal)) continue;
      drop(key);
      latest.current(pin);
    }
  }, [pending, snapshot, drop]);

  return pinWhenListed;
}
