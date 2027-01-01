import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { parseSetupState, type SetupState } from '../model/setup';
import { PLAN_SETUP_COMMAND, RUN_SETUP_COMMAND, SETUP_EVENT, SETUP_REQUESTED_EVENT, SETUP_STATE_COMMAND } from './names';
import type { SetupPort } from './port';

export function createTauriSetupPort(): SetupPort {
  return {
    state: async () => parseSetupState(await invoke(SETUP_STATE_COMMAND)),
    look: (look) => invoke(PLAN_SETUP_COMMAND, { look }),
    run: (id) => invoke(RUN_SETUP_COMMAND, { id }),
    onState: (listener, onInvalid) => listen(SETUP_EVENT, (event) => {
      let state: SetupState;
      try {
        state = parseSetupState(event.payload);
      } catch (cause) {
        onInvalid(cause);
        return;
      }
      listener(state);
    }),
    onRequested: (listener) => listen(SETUP_REQUESTED_EVENT, () => listener()),
  };
}
