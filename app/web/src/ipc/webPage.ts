import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type OpenedPage, parseWebPageEvent, type WebPageEvent } from '../model/webPage';
import {
  CLEAR_PAGE_DATA_COMMAND,
  DECIDE_PAGE_COMMAND,
  DROP_PAGE_COMMAND,
  FOCUS_APP_COMMAND,
  FOCUS_PAGE_COMMAND,
  OPEN_PAGE_COMMAND,
  PLACE_PAGE_COMMAND,
  RELOAD_PAGE_COMMAND,
  SHOW_PAGE_COMMAND,
  WEB_PAGE_EVENT,
} from './names';
import type { WebPagePort } from './port';

/** The names alone, so that a caller's wider object sends nothing more. */
const named = ({ hostId, space, panel, opened }: OpenedPage) => ({ hostId, space, panel, opened });

export function createTauriWebPagePort(): WebPagePort {
  return {
    async open(page, place, visible) {
      await invoke(OPEN_PAGE_COMMAND, { ...named(page), place, visible });
    },
    async place(page, place) {
      await invoke(PLACE_PAGE_COMMAND, { ...named(page), place });
    },
    async show(page, visible) {
      await invoke(SHOW_PAGE_COMMAND, { ...named(page), visible });
    },
    async reload(page) {
      await invoke(RELOAD_PAGE_COMMAND, named(page));
    },
    async drop(page) {
      await invoke(DROP_PAGE_COMMAND, named(page));
    },
    async clearData({ hostId, space, panel }) {
      await invoke(CLEAR_PAGE_DATA_COMMAND, { hostId, space, panel });
    },
    async focus(page) {
      await invoke(FOCUS_PAGE_COMMAND, named(page));
    },
    async focusApp() {
      await invoke(FOCUS_APP_COMMAND);
    },
    async decide(page, decision) {
      await invoke(DECIDE_PAGE_COMMAND, { ...named(page), decision });
    },
    onEvent(listener, onInvalid) {
      return listen(WEB_PAGE_EVENT, ({ payload }) => {
        let event: WebPageEvent;
        try {
          event = parseWebPageEvent(payload);
        } catch (cause) {
          onInvalid(cause);
          return;
        }
        listener(event);
      });
    },
  };
}
