import { describe, expect, it } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelList, PanelSummary } from '../../src/model/panels';
import { type CloseQuestion, questionStillMatches } from '../../src/shell/closeQuestion';

const space = { hostId: 'h' as HostId, path: '/work' };

function summary(
  id: string,
  lifetime: PanelSummary['lifetime'],
  state: PanelSummary['state'] = 'validated',
): PanelSummary {
  return {
    id,
    title: null,
    renderer: 'markdown',
    revision: '1' as DecimalU64,
    state,
    error: null,
    createdBy: null,
    lifetime,
  };
}

function list(panels: PanelSummary[], skipped: PanelList['skipped'] = []): PanelList {
  return { space: '/work', panels, skipped, error: null };
}

const persistent: CloseQuestion = { space, panel: 'p', label: 'p', lifetime: 'persistent' };
const scratch: CloseQuestion = { ...persistent, lifetime: 'scratch' };

describe('questionStillMatches', () => {
  it('holds while the panel is listed with the lifetime the question showed', () => {
    expect(questionStillMatches(list([summary('p', 'persistent')]), persistent)).toBe(true);
    expect(questionStillMatches(list([summary('p', 'scratch')]), scratch)).toBe(true);
  });

  it('fails when the ID comes back as the other kind', () => {
    expect(questionStillMatches(list([summary('p', 'scratch')]), persistent)).toBe(false);
    expect(questionStillMatches(list([summary('p', 'persistent')]), scratch)).toBe(false);
  });

  it('fails when the panel is gone, removed, skipped or the list is loading', () => {
    expect(questionStillMatches(list([]), persistent)).toBe(false);
    expect(questionStillMatches(list([summary('p', 'persistent', 'removed')]), persistent)).toBe(false);
    expect(questionStillMatches(list([], [{ panel: 'p', reason: 'bad' }]), persistent)).toBe(false);
    expect(questionStillMatches(null, persistent)).toBe(false);
  });
});
