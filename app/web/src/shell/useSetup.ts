import { useCallback, useEffect, useRef, useState } from 'react';
import type { SetupPort } from '../ipc/port';
import type { SetupLook, SetupState } from '../model/setup';

export interface Setup {
  /** Null until the app has said it. */
  state: SetupState | null;
  /** Why the app couldn't be asked, or refused the last press. */
  error: string | null;
  /** A press was sent, and the app has shown no new state since. */
  sent: boolean;
  look: (look: SetupLook) => void;
  run: (id: string) => void;
}

const words = (cause: unknown): string => (cause instanceof Error ? cause.message : String(cause));

/**
 * The setup of this Mac, which the app goes on with whether or not a page shows it; null without a
 * port. `onRequested` is the menu's, and `onBegun` follows a press that began a setup's run, whose
 * page has the license.
 */
export function useSetup(port: SetupPort | undefined, onRequested: () => void, onBegun: () => void): Setup | null {
  const [state, setState] = useState<SetupState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sent, setSent] = useState(false);
  const revision = state?.revision ?? null;
  const requested = useRef(onRequested);
  requested.current = onRequested;
  const task = useRef(state?.task);
  task.current = state?.task;
  const begun = useRef(onBegun);
  begun.current = onBegun;

  useEffect(() => {
    if (port === undefined) return;
    let live = true;
    const stops: (() => void)[] = [];
    const keep = (unsubscribe: () => void): void => {
      if (live) stops.push(unsubscribe);
      else unsubscribe();
    };
    const take = (next: SetupState): void => {
      if (live) setState((current) => (current === null || next.revision > current.revision ? next : current));
    };
    const fail = (cause: unknown): void => {
      console.error('setting up this Mac:', cause);
      if (live) setError(words(cause));
    };
    // The event first: what changes before the answer is then not missed.
    port.onState(take, fail).then((unsubscribe) => {
      keep(unsubscribe);
      if (live) port.state().then(take, fail);
    }, fail);
    port.onRequested(() => live && requested.current()).then(keep, fail);
    return () => {
      live = false;
      for (const stop of stops) stop();
    };
  }, [port]);

  useEffect(() => {
    if (revision === null) return;
    setSent(false);
    setError(null);
  }, [revision]);

  const send = useCallback((command: (port: SetupPort) => Promise<void>) => {
    if (port === undefined) return;
    setSent(true);
    setError(null);
    command(port).catch((cause: unknown) => {
      setSent(false);
      setError(words(cause));
    });
  }, [port]);
  const look = useCallback((what: SetupLook) => send((to) => to.look(what)), [send]);
  const run = useCallback((id: string) => {
    const isSetUp = task.current === 'set_up';
    send((to) => to.run(id).then(() => { if (isSetUp) begun.current(); }));
  }, [send]);
  return port === undefined ? null : { state, error, sent, look, run };
}
