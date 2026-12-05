import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { parseAppSettingsLoad, parseBase } from '../model/appSettings';
import { type HerdrLookReport, parseHerdrLookReport } from '../model/herdrLook';
import {
  APP_SETTINGS_COMMAND,
  HERDR_LOOK_COMMAND,
  HERDR_LOOK_EVENT,
  SET_APP_SETTINGS_COMMAND,
} from './names';
import type { LookPort } from './port';

export function createTauriLookPort(): LookPort {
  return {
    async loadAppSettings() {
      return parseAppSettingsLoad(await invoke(APP_SETTINGS_COMMAND));
    },
    async saveAppSettings(settings, base, overwriteInvalid = false) {
      return parseBase(await invoke(SET_APP_SETTINGS_COMMAND, { settings, overwriteInvalid, base }));
    },
    async getHerdrLook() {
      return parseHerdrLookReport(await invoke(HERDR_LOOK_COMMAND));
    },
    onHerdrLook(listener, onInvalid) {
      return listen(HERDR_LOOK_EVENT, (event) => {
        let report: HerdrLookReport;
        try {
          report = parseHerdrLookReport(event.payload);
        } catch (cause) {
          onInvalid(cause);
          return;
        }
        listener(report);
      });
    },
  };
}
