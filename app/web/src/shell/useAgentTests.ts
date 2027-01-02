import { useCallback, useEffect, useState } from 'react';
import type { AgentTestPort } from '../ipc/port';
import { type AgentTest, type AgentTests, goesOnWith } from '../model/agentTests';

const NO_TESTS: readonly AgentTest[] = [];

export interface AgentTestsState {
  tests: readonly AgentTest[];
  /** The test in the window: as it was last, once it is over. */
  watched: { test: AgentTest; over: boolean } | null;
  /** Shows a test in the window, or closes the window when it shows that one. */
  watch: (test: AgentTest) => void;
  close: () => void;
}

/** The agents' tests in this app, and the one the user watches. Once it is over its window goes on to that agent's next one. */
export function useAgentTests(port: AgentTestPort | undefined): AgentTestsState {
  const [{ tests }, setTests] = useState<AgentTests>({ number: -1, tests: NO_TESTS });
  const [opened, setOpened] = useState<AgentTest | null>(null);

  useEffect(() => {
    if (port === undefined) return;
    let live = true;
    const take = (next: AgentTests): void => {
      if (live) setTests((now) => (next.number > now.number ? next : now));
    };
    const invalid = (cause: unknown): void => console.error("the agents' tests can't be read", cause);
    // A document before this one may have watched one, which would go on.
    port.watch(null, null).catch(invalid);
    const listening = port.onTests(take, invalid);
    // Those from before: the event tells of changes only.
    listening.then(() => port.tests()).then(take, invalid);
    return () => {
      live = false;
      listening.then((unlisten) => unlisten(), () => undefined);
    };
  }, [port]);

  const now = opened === null ? null : goesOnWith(tests, opened);
  if (now !== null && now !== opened) setOpened(now);
  const watch = useCallback((test: AgentTest) => {
    setOpened((before) => (before?.id === test.id ? null : test));
  }, []);
  const close = useCallback(() => setOpened(null), []);
  return { tests, watched: opened === null ? null : { test: now ?? opened, over: now === null }, watch, close };
}
