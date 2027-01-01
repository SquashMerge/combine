import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { ANSWER_QUIT_COMMAND, QUIT_APP_COMMAND, QUIT_REQUESTED_EVENT, SET_UNSENT_COMMENTS_COMMAND } from './names';
import type { Leaving, QuitPort } from './port';

function parseLeaving(payload: unknown): Leaving | null {
  const leave = typeof payload === 'object' && payload !== null && 'leave' in payload ? payload.leave : null;
  return leave === 'quit' || leave === 'reload' ? leave : null;
}

export function createTauriQuitPort(): QuitPort {
  return {
    setUnsentComments: (count) => invoke(SET_UNSENT_COMMENTS_COMMAND, { count }),
    answerQuit: (answer) => invoke(ANSWER_QUIT_COMMAND, { answer }),
    quit: () => invoke(QUIT_APP_COMMAND),
    onQuitRequested: (listener) => listen(QUIT_REQUESTED_EVENT, ({ payload }) => {
      const leave = parseLeaving(payload);
      // Left unanswered, so the app goes on by itself the next time.
      if (leave === null) console.error('unexpected quit request', payload);
      else listener(leave);
    }),
  };
}
