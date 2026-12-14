import { describe, expect, it } from 'vitest';
import { parsePanelsChanged } from '../../src/model/panels';
import { loadPagingEventFixture } from '../fixtures/paging';

const fixture = loadPagingEventFixture();

describe('paging-event.json', () => {
  it('holds exactly the five events the Tauri side pins', () => {
    expect(Object.keys(fixture)).toEqual([
      'pageRequestedPublished', 'pageRequestedFailed', 'pageRequestedSuperseded', 'pageRequestedRefused', 'pagedList',
    ]);
  });

  it('parses each page_requested to its outcome with decimal strings intact', () => {
    const base = { kind: 'page_requested', hostId: 'host-1', nativeSession: '1', request: '31', space: '/work', panel: 'issues' };
    expect(parsePanelsChanged(fixture.pageRequestedPublished)).toEqual({ ...base, outcome: 'published', resultId: '9007199254740993' });
    expect(parsePanelsChanged(fixture.pageRequestedFailed)).toEqual({
      ...base, outcome: 'failed', code: 'loader_failed', message: 'the loader exited with status 1',
    });
    expect(parsePanelsChanged(fixture.pageRequestedSuperseded)).toEqual({ ...base, outcome: 'superseded' });
    expect(parsePanelsChanged(fixture.pageRequestedRefused)).toMatchObject({ ...base, outcome: 'refused', code: 'not_offered' });
  });

  it('parses the announcement later pages', () => {
    const list = parsePanelsChanged(fixture.pagedList);
    if (list.kind !== 'list') throw new Error('a list');
    expect(list.list.panels[0]?.plugin?.announcement?.laterPages).toEqual(['9007199254740993', '9007199254740995']);
  });

  it('refuses an unknown outcome and an unknown refusal code', () => {
    expect(() => parsePanelsChanged({ ...fixture.pageRequestedSuperseded, outcome: 'later' })).toThrow('outcome');
    expect(() => parsePanelsChanged({ ...fixture.pageRequestedRefused, code: 'nope' })).toThrow('refusal');
  });
});
