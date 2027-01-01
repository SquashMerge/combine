import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type AgentTests, parseAgentTests, parseTestPicture } from '../model/agentTests';
import { AGENT_TESTS_COMMAND, AGENT_TESTS_EVENT, LOOK_AT_TEST_COMMAND } from './names';
import type { AgentTestPort } from './port';

export function createTauriAgentTestPort(): AgentTestPort {
  return {
    async tests() {
      return parseAgentTests(await invoke(AGENT_TESTS_COMMAND));
    },
    async picture(test, seen) {
      return parseTestPicture(await invoke<ArrayBuffer>(LOOK_AT_TEST_COMMAND, { test, seen }));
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
