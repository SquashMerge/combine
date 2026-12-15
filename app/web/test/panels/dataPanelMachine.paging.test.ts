import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import { initialState, type Input } from '../../src/panels/dataPanelMachine';
import { pagesOf } from '../../src/panels/laterPages';
import {
  PAGED_LIST_KIND, drawnFirstPage, drive, effectsOf, issue, pageContent, pagedEntry,
} from '../fixtures/paging';

const first = () => pageContent('10', [issue(1), issue(2)], 'c2');
const sync = (resultId: string, later: string[] = []): Input => ({
  kind: 'sync', entry: pagedEntry(resultId, later), session: 1, connected: true, focused: false,
});


/** Pulls and presents a newer first page on a machine that already drew an older one. */
function presentNext(state: Parameters<typeof drive>[0], resultId: string, content: ReturnType<typeof pageContent>, later: string[] = []) {
  const synced = drive(state, sync(resultId, later));
  const fetch = effectsOf(synced.effects, 'fetchResult')[0]!;
  const fetched = drive(synced.state, { kind: 'fetched', token: fetch.token, content });
  const token = fetched.state.plugin.rendering!.token;
  return drive(fetched.state, { kind: 'prepared', token, outcome: { kind: 'view', hasTable: false } });
}

function withLater(later: string[]) {
  const drawn = drawnFirstPage('10', first());
  return drive(drawn.state, sync('10', later));
}

describe('later page pulls', () => {
  it('pulls one listed page at a time, only after the first page is drawn', () => {
    const started = drive(initialState(), sync('10', ['11', '12']));
    expect(effectsOf(started.effects, 'fetchPage')).toEqual([]);
    const listed = withLater(['11', '12']);
    expect(effectsOf(listed.effects, 'fetchPage')).toEqual([{ kind: 'fetchPage', token: expect.any(Number), resultId: '11' }]);
    const again = drive(listed.state, sync('10', ['11', '12']));
    expect(effectsOf(again.effects, 'fetchPage')).toEqual([]);
  });

  it('does not pull while the first page is being pulled again', () => {
    const drawn = drawnFirstPage('10', first());
    const resync = drive(drawn.state, { kind: 'resync' }, sync('10', ['11']));
    expect(effectsOf(resync.effects, 'fetchPage')).toEqual([]);
  });

  it('holds a pulled page and then pulls the next', () => {
    const listed = withLater(['11', '12']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const done = drive(listed.state, { kind: 'pageFetched', token, content: pageContent('11', [issue(3)], 'c3') });
    expect(pagesOf(done.state.plugin).held.map((page) => page.resultId)).toEqual(['11']);
    expect(effectsOf(done.effects, 'fetchPage').map((e) => e.resultId)).toEqual(['12']);
    expect(effectsOf(done.effects, 'fetchResult')).toEqual([]);
  });

  it('counts a page of another result, descriptor or kind as gone', () => {
    for (const mutate of [
      (c: ReturnType<typeof pageContent>) => ({ ...c, resultId: '99' as DecimalU64 }),
      (c: ReturnType<typeof pageContent>) => ({ ...c, descriptorHash: 'other' }),
      (c: ReturnType<typeof pageContent>) => ({ ...c, kindHash: 'f0'.repeat(32) }),
    ]) {
      const listed = withLater(['11']);
      const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
      const done = drive(listed.state, { kind: 'pageFetched', token, content: mutate(pageContent('11', [issue(3)], null)) });
      expect(pagesOf(done.state.plugin)).toMatchObject({ held: [], gone: ['11'], pulling: null });
    }
  });

  it('ignores a page pulled under another token', () => {
    const listed = withLater(['11']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const done = drive(listed.state, { kind: 'pageFetched', token: token + 100, content: pageContent('11', [], null) });
    expect(done.state).toBe(listed.state);
  });

  it('marks a page gone when its pull says result_gone, and pulls on past it', () => {
    const listed = withLater(['11', '12']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const done = drive(listed.state, { kind: 'pageFetchFailed', token, code: 'result_gone', message: 'gone' });
    expect(pagesOf(done.state.plugin).gone).toEqual(['11']);
    expect(effectsOf(done.effects, 'fetchPage').map((e) => e.resultId)).toEqual(['12']);
  });

  it('pulls a replaced pull again instead of calling the page gone', () => {
    const listed = withLater(['11']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const done = drive(listed.state, { kind: 'pageFetchFailed', token, code: 'superseded', message: 'replaced' });
    expect(pagesOf(done.state.plugin).gone).toEqual([]);
    expect(effectsOf(done.effects, 'fetchPage').map((e) => e.resultId)).toEqual(['11']);
  });
});

describe('Load more', () => {
  it('asks for the cursor the last drawn page offers', () => {
    const drawn = drawnFirstPage('10', first());
    const asked = drive(drawn.state, { kind: 'loadMore' });
    expect(effectsOf(asked.effects, 'requestPage')).toEqual([{ kind: 'requestPage', token: expect.any(Number), cursor: 'c2' }]);
    expect(pagesOf(asked.state.plugin).request).toMatchObject({ cursor: 'c2' });
    const again = drive(asked.state, { kind: 'loadMore' });
    expect(effectsOf(again.effects, 'requestPage')).toEqual([]);
  });

  it('asks for the cursor of the last held page', () => {
    const listed = withLater(['11']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const held = drive(listed.state, { kind: 'pageFetched', token, content: pageContent('11', [issue(3)], 'c3') }, { kind: 'loadMore' });
    expect(effectsOf(held.effects, 'requestPage')[0]?.cursor).toBe('c3');
  });

  it.each(['base', 'tail', 'cursor'] as const)('compares the captured %s immediately before requesting a page', (field) => {
    const listed = withLater(['11']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const { state } = drive(listed.state, { kind: 'pageFetched', token, content: pageContent('11', [issue(3)], 'c3') });
    const expected = { base: '10' as DecimalU64, tail: '11' as DecimalU64, cursor: 'c3' };
    const outdated = drive(state, { kind: 'loadMore', expected: { ...expected, [field]: '9' } });
    expect(outdated.state).toBe(state);
    expect(effectsOf(outdated.effects, 'requestPage')).toEqual([]);
    const admitted = drive(state, { kind: 'loadMore', expected });
    expect(pagesOf(admitted.state.plugin).request).toMatchObject(expected);
    expect(effectsOf(admitted.effects, 'requestPage')).toEqual([{ kind: 'requestPage', token: expect.any(Number), cursor: 'c3' }]);
  });

  it('is ignored with no offer', () => {
    const drawn = drawnFirstPage('10', pageContent('10', [issue(1)], null));
    expect(drive(drawn.state, { kind: 'loadMore' }).effects).toEqual([]);
  });

  it('is ignored while a newer first page is announced', () => {
    const drawn = drawnFirstPage('10', first());
    const newer = drive(drawn.state, sync('20'));
    expect(effectsOf(drive(newer.state, { kind: 'loadMore' }).effects, 'requestPage')).toEqual([]);
  });

  function requested() {
    const drawn = drawnFirstPage('10', first());
    const asked = drive(drawn.state, { kind: 'loadMore' });
    return { state: asked.state, token: effectsOf(asked.effects, 'requestPage')[0]!.token };
  }

  it('waits for the announcement after a published page', () => {
    const { state, token } = requested();
    const done = drive(state, { kind: 'pageRequested', token, outcome: { outcome: 'published', resultId: '11' as DecimalU64 } });
    expect(pagesOf(done.state.plugin)).toMatchObject({ request: null, awaiting: '11', problem: null });
    const listed = drive(done.state, sync('10', ['11']));
    expect(pagesOf(listed.state.plugin)).toMatchObject({ awaiting: null, announced: ['11'] });
    expect(effectsOf(listed.effects, 'fetchPage').map((e) => e.resultId)).toEqual(['11']);
  });

  it('does not wait when the announcement already lists the page', () => {
    const { state, token } = requested();
    const listed = drive(state, sync('10', ['11']));
    const done = drive(listed.state, { kind: 'pageRequested', token, outcome: { outcome: 'published', resultId: '11' as DecimalU64 } });
    expect(pagesOf(done.state.plugin).awaiting).toBeNull();
  });

  it.each([
    ['failed', { outcome: 'failed', code: 'loader_failed', message: 'exit 1' }, true],
    ['refused', { outcome: 'refused', code: 'busy', message: 'try again' }, false],
  ] as const)('says a %s request as a problem with its alert flag', (_name, outcome, alert) => {
    const { state, token } = requested();
    const done = drive(state, { kind: 'pageRequested', token, outcome });
    expect(pagesOf(done.state.plugin)).toMatchObject({ request: null, problem: { message: outcome.message, alert } });
  });

  it('says nothing for an overtaken page run', () => {
    const { state, token } = requested();
    const done = drive(state, { kind: 'pageRequested', token, outcome: { outcome: 'superseded' } });
    expect(pagesOf(done.state.plugin)).toMatchObject({ request: null, problem: null, awaiting: null });
  });

  it('says a failed call as an alert and clears the problem on the next try', () => {
    const { state, token } = requested();
    const done = drive(state, { kind: 'pageRequestFailed', token, message: 'The host disconnected.' });
    expect(pagesOf(done.state.plugin).problem).toEqual({ message: 'The host disconnected.', alert: true });
    const retry = drive(done.state, { kind: 'loadMore' });
    expect(pagesOf(retry.state.plugin).problem).toBeNull();
  });

  it('ignores an answer under another token', () => {
    const { state, token } = requested();
    const done = drive(state, { kind: 'pageRequested', token: token + 1, outcome: { outcome: 'superseded' } });
    expect(done.state).toBe(state);
  });
});

describe('the pages follow the first page', () => {
  it('freezes the held pages while a newer first page is only announced', () => {
    const listed = withLater(['11']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const held = drive(listed.state, { kind: 'pageFetched', token, content: pageContent('11', [issue(3)], 'c3') });
    const newer = drive(held.state, sync('20', ['21']));
    expect(pagesOf(newer.state.plugin)).toMatchObject({ announced: ['11'], base: { resultId: '10' } });
    expect(effectsOf(newer.effects, 'fetchPage')).toEqual([]);
  });

  it('drops the held pages when a new first page is presented, and follows its later pages', () => {
    const listed = withLater(['11']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const held = drive(listed.state, { kind: 'pageFetched', token, content: pageContent('11', [issue(3)], 'c3') });
    const next = presentNext(held.state, '20', pageContent('20', [issue(1)], 'd2'), ['21']);
    expect(pagesOf(next.state.plugin)).toMatchObject({ base: { resultId: '20' }, held: [], announced: ['21'] });
    expect(effectsOf(next.effects, 'fetchPage').map((e) => e.resultId)).toEqual(['21']);
  });

  it('keeps the request across a new first page so its answer still matches', () => {
    const drawn = drawnFirstPage('10', first());
    const asked = drive(drawn.state, { kind: 'loadMore' });
    const request = pagesOf(asked.state.plugin).request!;
    const next = presentNext(asked.state, '20', pageContent('20', [issue(1)], 'd2'));
    expect(pagesOf(next.state.plugin).request).toEqual(request);
    const answered = drive(next.state, {
      kind: 'pageRequested', token: request.token, outcome: { outcome: 'published', resultId: '11' as DecimalU64 },
    });
    expect(pagesOf(answered.state.plugin)).toMatchObject({ request: null, awaiting: null });
  });

  it('drops the pages on a disconnect', () => {
    const listed = withLater(['11']);
    const gone = drive(listed.state, { kind: 'disconnected' });
    expect(pagesOf(gone.state.plugin)).toMatchObject({ held: [], pulling: null, request: null });
    expect(effectsOf(gone.effects, 'fetchPage')).toEqual([]);
  });

  it('drops listed pages that are no longer listed', () => {
    const listed = withLater(['11', '12']);
    const token = effectsOf(listed.effects, 'fetchPage')[0]!.token;
    const held = drive(listed.state, { kind: 'pageFetched', token, content: pageContent('11', [issue(3)], null) });
    const shorter = drive(held.state, sync('10', ['12']));
    expect(pagesOf(shorter.state.plugin).held).toEqual([]);
  });

  it('keeps no pages for a kind without paging', () => {
    const drawn = drawnFirstPage('10', first(), { kind: { ...PAGED_LIST_KIND('append'), paging: null } });
    expect(drawn.state.plugin.pages).toBeUndefined();
  });
});

describe('an empty first page', () => {
  it('is presented as a view with Load more when it has an offer', () => {
    const drawn = drawnFirstPage('10', pageContent('10', [], 'c2'), { empty: true });
    expect(drawn.state.plugin.drawn?.view).not.toBeNull();
    expect(effectsOf(drawn.effects, 'render')).toEqual([]);
    expect(drive(drawn.state, { kind: 'loadMore' }).effects).toHaveLength(1);
  });

  it.each([
    ['no offer', pageContent('10', [], null)],
    ['a truncated page', pageContent('10', [], 'c2', true)],
  ])('keeps the usual path with %s', (_name, content) => {
    const drawn = drawnFirstPage('10', content, { empty: true });
    expect(drawn.state.plugin.drawn).toBeNull();
    expect(effectsOf(drawn.effects, 'noDefault')).toHaveLength(1);
  });
});
