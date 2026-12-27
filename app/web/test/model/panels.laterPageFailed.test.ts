import { describe, expect, it } from 'vitest';
import { parsePanelsChanged } from '../../src/model/panels';
import { loadPagingEventFixture } from '../fixtures/paging';

/** A background refresh that couldn't load the later pages again, on protocol 23's existing fields (#434). */
describe('a list entry with a failed catch-up', () => {
  it('keeps the announcement, its later pages and its current mark', () => {
    const fixture = loadPagingEventFixture().pagedList as { list: { panels: Record<string, unknown>[] } };
    const error = { code: 'later_page_failed', message: 'page 2 timed out', line: null, column: null, snippet: null };
    const panels = fixture.list.panels.map((panel) => ({ ...panel, state: 'failed', error }));
    const parsed = parsePanelsChanged({ ...fixture, list: { ...fixture.list, panels } });
    if (parsed.kind !== 'list') throw new Error('a list');
    const panel = parsed.list.panels[0]!;
    expect([panel.state, panel.error]).toEqual(['failed', error]);
    expect(panel.plugin?.announcement).toMatchObject({
      resultId: '9007199254740993', mark: 'current', laterPages: ['9007199254740993', '9007199254740995'],
    });
  });
});
