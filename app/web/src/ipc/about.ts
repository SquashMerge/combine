import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { ABOUT_COMMAND, ABOUT_REQUESTED_EVENT, CLOSE_LICENSE_NOTICE_COMMAND, THIRD_PARTY_NOTICES_COMMAND } from './names';
import type { AboutInfo, AboutPort } from './port';

export function createTauriAboutPort(): AboutPort {
  return {
    load: () => invoke<AboutInfo>(ABOUT_COMMAND),
    thirdPartyNotices: () => invoke<string>(THIRD_PARTY_NOTICES_COMMAND),
    closeNotice: () => invoke(CLOSE_LICENSE_NOTICE_COMMAND),
    onRequested: (listener) => listen(ABOUT_REQUESTED_EVENT, () => listener()),
  };
}
