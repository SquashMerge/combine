import {
  isManagementWrite, managementTargetIsCurrent, parseManagementResult,
} from '../model/spaceManagement';
import { createManagementChannel } from './management';
import type { SpaceManagementPort } from './port';

export const MANAGE_HERDR_SPACES_COMMAND = 'manage_herdr_spaces';
export const SPACE_MANAGEMENT_EVENT = 'herdr-space-management';

export function createTauriSpaceManagementPort(): SpaceManagementPort {
  return createManagementChannel({
    command: MANAGE_HERDR_SPACES_COMMAND,
    event: SPACE_MANAGEMENT_EVENT,
    subject: 'space management',
    isCurrent: managementTargetIsCurrent,
    isWrite: isManagementWrite,
    parseResult: parseManagementResult,
  });
}
