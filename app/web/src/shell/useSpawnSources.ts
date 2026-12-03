import { useEffect, useRef, useState } from 'react';
import type { SpawnPort } from '../ipc/port';
import type { TermId } from '../model/ids';
import { type SpaceKey, spaceKeyId } from '../model/space';
import { SpawnError, type SpawnSource, TEMPLATE_CHANGED, type TemplateList } from '../model/spawn';

export type Listing =
  | { kind: 'loading' }
  | { kind: 'loaded'; list: TemplateList }
  | { kind: 'failed'; message: string };

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * The spawn sources of a space (the Shell and its templates) and the pick that starts one. The
 * caller decides when the sources are wanted (`active`) and when to list them (`load`).
 */
export function useSpawnSources(
  port: SpawnPort,
  space: SpaceKey | null,
  connected: boolean,
  active: boolean,
) {
  const [listing, setListing] = useState<Listing>({ kind: 'loading' });
  const [starting, setStarting] = useState<string | null>(null);
  const [spawnError, setSpawnError] = useState<string | null>(null);
  const generation = useRef(0);
  const busyRef = useRef(false);
  // The host reconnected while a pick was running: the list is stale, but listing again then would
  // drop the pick's answer, so the refresh waits for that answer.
  const refreshOwed = useRef(false);
  const spaceId = space === null ? null : spaceKeyId(space);

  useEffect(() => {
    generation.current += 1;
    busyRef.current = false;
    refreshOwed.current = false;
    setStarting(null);
    setSpawnError(null);
    setListing({ kind: 'loading' });
  }, [spaceId]);

  // The owner can unmount with the space still selected. Its pending listing and pick are dropped
  // then too: a late reply must not reach `onStarted` and replace the activation a newer pick
  // asked for.
  useEffect(
    () => () => {
      generation.current += 1;
      busyRef.current = false;
    },
    [],
  );

  // The host connected again while the sources were wanted: the old list may be stale, so list
  // again, now or, while a pick runs, once it is answered.
  const wasConnected = useRef(connected);
  const connectedNow = useRef(connected);
  connectedNow.current = connected;
  useEffect(() => {
    const reconnected = connected && !wasConnected.current;
    wasConnected.current = connected;
    if (!reconnected || !active || space === null) return;
    if (busyRef.current) refreshOwed.current = true;
    else load();
    // Only a change of connection lists again; `active` and `space` are read as they are now.
  }, [connected]);

  function load() {
    if (space === null) return;
    refreshOwed.current = false;
    generation.current += 1;
    const mine = generation.current;
    setListing({ kind: 'loading' });
    port.listTemplates(space.hostId, space.path).then(
      (list) => {
        if (generation.current === mine) setListing({ kind: 'loaded', list });
      },
      (error: unknown) => {
        if (generation.current === mine) setListing({ kind: 'failed', message: messageOf(error) });
      },
    );
  }

  function busy(): boolean {
    return busyRef.current;
  }

  function clearError() {
    setSpawnError(null);
  }

  /**
   * Drops the pending listing and the owed refresh. A pick already sent is the user's approval and
   * can't be taken back: it stays, and this returns false until it is answered.
   */
  function stop(): boolean {
    if (busyRef.current) return false;
    generation.current += 1;
    refreshOwed.current = false;
    setStarting(null);
    return true;
  }

  function choose(
    key: string,
    source: SpawnSource,
    onStarted: (space: SpaceKey, terminal: TermId, instance: string | null) => void,
  ) {
    if (space === null || busyRef.current) return;
    busyRef.current = true;
    const mine = generation.current;
    setStarting(key);
    setSpawnError(null);
    port.spawnTerminal(space.hostId, space.path, source).then(
      (spawned) => {
        if (generation.current !== mine) return;
        busyRef.current = false;
        refreshOwed.current = false;
        setStarting(null);
        onStarted(space, spawned.terminal, spawned.instance);
      },
      (error: unknown) => {
        if (generation.current !== mine) return;
        busyRef.current = false;
        setStarting(null);
        if (error instanceof SpawnError && error.code === TEMPLATE_CHANGED) {
          // The listed definition is stale: show the new one and wait for another click.
          setSpawnError(error.message);
          load();
          return;
        }
        setSpawnError(`Couldn't add the terminal: ${messageOf(error)}`);
        // A reconnect during the pick owes the sources a new list; the refusal stays shown above
        // it. Still disconnected, the reconnect itself lists again.
        if (refreshOwed.current && connectedNow.current) load();
      },
    );
  }

  return { listing, starting, spawnError, busy, load, clearError, stop, choose };
}
