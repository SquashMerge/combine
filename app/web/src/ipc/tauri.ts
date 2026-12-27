import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { parseClientState } from '../model/clientState';
import { type HostsSnapshot, parseHostsSnapshot } from '../model/hosts';
import { parseDecimalU64 } from '../model/ids';
import { parseLayoutEvent } from '../model/layout';
import { parsePopupBoxes } from '../model/popupBox';
import {
  CLIENT_STATE_COMMAND,
  HOSTS_EVENT,
  HOSTS_SNAPSHOT_COMMAND,
  LAYOUT_EVENT,
  MUTATE_LAYOUT_COMMAND,
  OPEN_URL_COMMAND,
  POPUP_BOXES_COMMAND,
  RETRY_HOST_COMMAND,
  SET_CLIENT_SPACE_STATE_COMMAND,
  SET_HOST_COLLAPSED_COMMAND,
  SET_LAST_SPACE_COMMAND,
  SET_POPUP_BOX_COMMAND,
  SET_SPACE_ORDER_COMMAND,
  UNWATCH_LAYOUT_COMMAND,
  WATCH_LAYOUT_COMMAND,
} from './names';
import type { ClientStatePort, HostsPort, LayoutPort, OpenUrlPort } from './port';

export function createTauriHostsPort(): HostsPort {
  return {
    async getSnapshot() {
      return parseHostsSnapshot(await invoke(HOSTS_SNAPSHOT_COMMAND));
    },
    onSnapshot(listener, onInvalid) {
      return listen(HOSTS_EVENT, (event) => {
        let snapshot: HostsSnapshot;
        try {
          snapshot = parseHostsSnapshot(event.payload);
        } catch (cause) {
          onInvalid(cause);
          return;
        }
        listener(snapshot);
      });
    },
    async retryHost(name) {
      await invoke(RETRY_HOST_COMMAND, { name });
    },
  };
}

export function createTauriClientStatePort(): ClientStatePort {
  return {
    async load(hostId) {
      return parseClientState(await invoke(CLIENT_STATE_COMMAND, { hostId }));
    },
    async setSpaceState(hostId, path, state) {
      await invoke(SET_CLIENT_SPACE_STATE_COMMAND, { hostId, path, state });
    },
    async setLastSpace(hostId, spaceId, selectedAtMs) {
      await invoke(SET_LAST_SPACE_COMMAND, { hostId, spaceId, selectedAtMs });
    },
    async setSpaceOrder(hostId, spaceOrder) {
      await invoke(SET_SPACE_ORDER_COMMAND, { hostId, spaceOrder: [...spaceOrder] });
    },
    async setCollapsed(hostId, collapsed) {
      await invoke(SET_HOST_COLLAPSED_COMMAND, { hostId, collapsed });
    },
    async loadPopups() {
      return parsePopupBoxes(await invoke(POPUP_BOXES_COMMAND));
    },
    async setPopup(popup, place) {
      await invoke(SET_POPUP_BOX_COMMAND, { popup, place });
    },
  };
}

export function createTauriLayoutPort(): LayoutPort {
  return {
    async watchLayout(hostId, space) {
      return parseDecimalU64(await invoke(WATCH_LAYOUT_COMMAND, { hostId, space }));
    },
    async unwatchLayout(hostId) {
      await invoke(UNWATCH_LAYOUT_COMMAND, { hostId });
    },
    async mutateLayout(hostId, space, baseLayoutRevision, ops) {
      return parseDecimalU64(
        await invoke(MUTATE_LAYOUT_COMMAND, { hostId, space, baseLayoutRevision, ops }),
      );
    },
    onLayoutEvent(listener) {
      return listen(LAYOUT_EVENT, (event) => listener(parseLayoutEvent(event.payload)));
    },
  };
}

export function createTauriOpenUrlPort(): OpenUrlPort {
  return {
    async openUrl(url) {
      try {
        await invoke(OPEN_URL_COMMAND, { url });
      } catch {
        return false;
      }
    },
  };
}
