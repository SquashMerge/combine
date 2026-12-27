import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type AppUrl, type AppUrlsEvent, parseAppUrlsEvent } from '../model/appUrls';
import { parseDecimalU64 } from '../model/ids';
import {
  APP_URLS_EVENT,
  APPROVE_APP_URL_COMMAND,
  FORGET_APP_URL_COMMAND,
  OPEN_APP_URL_COMMAND,
  SAVE_APP_URLS_COMMAND,
  STEP_APP_URL_COMMAND,
} from './names';
import type { AppUrlPort } from './port';

/** The three fields alone, so that a caller's wider object sends nothing more. */
const plain = ({ name, url, ports }: AppUrl): AppUrl => ({ name, url, ports });

export function createTauriAppUrlPort(): AppUrlPort {
  return {
    async open({ hostId, space, opened }, { url, ports }, place, visible) {
      await invoke(OPEN_APP_URL_COMMAND, { hostId, space, url, ports, opened, place, visible });
    },
    async step({ hostId, space, opened }, url, step) {
      await invoke(STEP_APP_URL_COMMAND, { hostId, space, url, opened, step });
    },
    async forget(hostId, space, url) {
      await invoke(FORGET_APP_URL_COMMAND, { hostId, space, url });
    },
    async save(hostId, space, expected, urls) {
      const args = { hostId, space, expected: expected.map(plain), urls: urls.map(plain) };
      return parseDecimalU64(await invoke(SAVE_APP_URLS_COMMAND, args));
    },
    async approve(hostId, space, { url, ports }) {
      return parseDecimalU64(await invoke(APPROVE_APP_URL_COMMAND, { hostId, space, url, ports }));
    },
    onEvent(listener, onInvalid) {
      return listen(APP_URLS_EVENT, ({ payload }) => {
        let event: AppUrlsEvent;
        try {
          event = parseAppUrlsEvent(payload);
        } catch (cause) {
          onInvalid(cause);
          return;
        }
        listener(event);
      });
    },
  };
}
