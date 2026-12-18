import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import type { DataState } from '../../src/panels/dataPanelMachine';
import { LOADED_ROWS_COPY, PAGES_MISSING_COPY, dataView } from '../../src/panels/dataPanelView';
import { pagesOf } from '../../src/panels/laterPages';
import { PAGED_LIST_KIND, PAGED_TABLE_KIND, drawnFirstPage, drive, effectsOf, issue, pageContent, pagedEntry } from '../fixtures/paging';

const NOW = 5_000;
const view = (state: DataState, later: string[] = []) => dataView(state, pagedEntry('10', later), 'issues', NOW);

function withPages(state: DataState, change: Partial<ReturnType<typeof pagesOf>>): DataState {
  return { ...state, plugin: { ...state.plugin, pages: { ...pagesOf(state.plugin), ...change } } };
}

describe('paging notices', () => {
  it('names the assembled count when more exists, and the filter note only with a table', () => {
    const list = drawnFirstPage('10', pageContent('10', [issue(1), issue(2)], 'c2'));
    expect(view(list.state).notices).toEqual(['Showing the first 2 records.']);
    const table = drawnFirstPage('10', pageContent('10', [issue(1), issue(2)], 'c2'), { kind: PAGED_TABLE_KIND('append'), hasTable: true });
    expect(view(table.state).notices).toEqual(['Showing the first 2 records.', LOADED_ROWS_COPY]);
  });

  it('marks the routine notes a table toolbar folds into its count, and never a problem', () => {
    const table = drawnFirstPage('10', pageContent('10', [issue(1), issue(2)], 'c2'), { kind: PAGED_TABLE_KIND('append'), hasTable: true });
    expect(view(table.state).showing).toEqual({ count: 2, notes: ['Showing the first 2 records.', LOADED_ROWS_COPY] });
    const list = drawnFirstPage('10', pageContent('10', [issue(1), issue(2)], 'c2'));
    expect(view(list.state).showing).toEqual({ count: 2, notes: ['Showing the first 2 records.'] });
    const missing = withPages(table.state, { announced: ['11' as DecimalU64], gone: ['11' as DecimalU64] });
    expect(view(missing, ['11']).showing?.notes).not.toContain(PAGES_MISSING_COPY);
    const end = drawnFirstPage('10', pageContent('10', [issue(1)], null));
    expect(view(end.state).showing).toBeNull();
  });

  it('counts the records after the merge removed duplicates', () => {
    const listed = drive(drawnFirstPage('10', pageContent('10', [issue(1), issue(2), issue(3)], 'c2')).state,
      { kind: 'sync', entry: pagedEntry('10', ['11']), session: 1, connected: true, focused: false });
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const held = drive(listed.state, { kind: 'pageFetched', token, content: pageContent('11', [issue(3, 'Newer'), issue(4)], 'c3') });
    expect(dataView(held.state, pagedEntry('10', ['11']), 'issues', NOW).notices).toEqual(['Showing the first 4 records.']);
  });

  it('says nothing at the end of the list', () => {
    const end = drawnFirstPage('10', pageContent('10', [issue(1)], null));
    expect(view(end.state).notices).toEqual([]);
  });

  it('gives the note alone for a truncated page', () => {
    const truncated = drawnFirstPage('10', pageContent('10', [issue(1)], null, true));
    expect(view(truncated.state).notices).toEqual(['Showing the first 1 records.']);
    expect(view(truncated.state).state).toBe('current');
  });

  it('says a gone page and stops the count at the hole', () => {
    const drawn = drawnFirstPage('10', pageContent('10', [issue(1)], 'c2'), { kind: PAGED_TABLE_KIND('append'), hasTable: true });
    const missing = withPages(drawn.state, { announced: ['11' as DecimalU64], gone: ['11' as DecimalU64] });
    expect(view(missing, ['11']).notices).toEqual(['Showing the first 1 records.', LOADED_ROWS_COPY, PAGES_MISSING_COPY]);
  });

  it('keeps the first page notices for a produces table whose first page has more', () => {
    const produced = drawnFirstPage('10', pageContent('10', [issue(1), issue(2)], 'c2'));
    const stripped: DataState = {
      ...produced.state,
      plugin: { ...produced.state.plugin, drawn: { ...produced.state.plugin.drawn!, view: null, kind: null, hasTable: true } },
    };
    delete (stripped.plugin as { pages?: unknown }).pages;
    expect(view(stripped).notices).toEqual(['Showing the first 2 records.', LOADED_ROWS_COPY]);
    expect(view(stripped).content).toBe(true);
  });
});

describe('paging problems', () => {
  it('adds the problem as a line with its alert flag', () => {
    const drawn = drawnFirstPage('10', pageContent('10', [issue(1)], 'c2'));
    const alert = withPages(drawn.state, { problem: { message: 'the loader exited with status 1', alert: true } });
    expect(view(alert).lines).toEqual([{ text: "Couldn't load more: the loader exited with status 1", alert: true }]);
    const refused = withPages(drawn.state, { problem: { message: 'try again', alert: false } });
    expect(view(refused).lines).toEqual([{ text: "Couldn't load more: try again", alert: false }]);
  });

  it('has no line without a problem', () => {
    expect(view(drawnFirstPage('10', pageContent('10', [issue(1)], 'c2')).state).lines).toEqual([]);
  });
});

describe('a non-paged kind', () => {
  it('keeps its existing notices', () => {
    const drawn = drawnFirstPage('10', pageContent('10', [issue(1)], null), { kind: { ...PAGED_LIST_KIND('append'), paging: null } });
    expect(view(drawn.state).notices).toEqual([]);
  });
});
