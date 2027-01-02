import { Channel, invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type AgentTests, parseAgentTests, parseTestLook } from '../model/agentTests';
import { AGENT_TESTS_COMMAND, AGENT_TESTS_EVENT, LOOK_AT_TEST_COMMAND, WATCH_TEST_COMMAND } from './names';
import type { AgentTestPort } from './port';

export function createTauriAgentTestPort(): AgentTestPort {
  return {
    async tests() {
      return parseAgentTests(await invoke(AGENT_TESTS_COMMAND));
    },
    async look(test, seen) {
      return parseTestLook(await invoke<ArrayBuffer>(LOOK_AT_TEST_COMMAND, { test, seen }));
    },
    watch(test, place) {
      return new Promise((answer, fail) => {
        // The call itself ends before the page is moved.
        const done = new Channel<unknown>();
        done.onmessage = (isThere) => answer(isThere === true);
        invoke(WATCH_TEST_COMMAND, { test, place, done }).catch(fail);
      });
    },
    onTests(listener, onInvalid) {
      return listen(AGENT_TESTS_EVENT, ({ payload }) => {
        let tests: AgentTests;
        try {
          tests = parseAgentTests(payload);
        } catch (cause) {
          onInvalid(cause);
          return;
        }
        listener(tests);
      });
    },
  };
}
