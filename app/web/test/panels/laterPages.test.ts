import { describe, expect, it } from 'vitest';
import { parseDecimalU64, type DecimalU64 } from '../../src/model/ids';
import { parseResult } from '../../src/model/records';
import { canonicalKey, createPageAttempts, initialLaterPages, kindPaging, laterPagesOf, mergePages } from '../../src/panels/laterPages';
import { PAGED_LIST_KIND, PAGED_TABLE_KIND, drawnFirstPage, issue, pageContent, pagedAnnouncement } from '../fixtures/paging';

const append = { mode: 'append', key: '/id' } as const;
const snapshot = { mode: 'snapshot', key: '/id' } as const;
const page = (...records: object[]) => parseResult({ records })!;

describe('page attempts', () => {
  const offer = (base: string, tail: string, cursor: string) => ({
    base: parseDecimalU64(base), tail: parseDecimalU64(tail), cursor,
  });

  it('compares base first, in numeric rather than string or floating-point order', () => {
    const attempts = createPageAttempts(() => true, () => true);
    attempts.record(offer('99', '18446744073709551615', 'first'));
    expect(attempts.canAuto(offer('100', '100', 'first'))).toBe(true);
    attempts.record(offer('9007199254740993', '9007199254740993', 'newer'));
    expect(attempts.canAuto(offer('9007199254740992', '9007199254740994', 'new-tail'))).toBe(false);
    attempts.record(offer('9007199254740992', '9007199254740994', 'retry'));
    expect(attempts.canAuto(offer('9007199254740993', '9007199254740993', 'newer'))).toBe(false);
  });

  it('rejects a lower or equal tail and keeps the cursor of the highest attempt on retry', () => {
    const attempts = createPageAttempts(() => true, () => true);
    attempts.record(offer('10', '9007199254740993', 'A'));
    expect(attempts.canAuto(offer('10', '9007199254740992', 'B'))).toBe(false);
    expect(attempts.canAuto(offer('10', '9007199254740993', 'B'))).toBe(false);
    attempts.record(offer('10', '9007199254740993', 'B'));
    attempts.record(offer('10', '9007199254740992', 'B'));
    expect(attempts.canAuto(offer('10', '9007199254740994', 'A'))).toBe(false);
    expect(attempts.canAuto(offer('10', '9007199254740994', 'B'))).toBe(true);
  });
});

describe('kindPaging', () => {
  it('reads the mode and a pointer key', () => {
    expect(kindPaging(PAGED_LIST_KIND('snapshot'))).toEqual(snapshot);
    expect(kindPaging({ paging: { mode: 'append', key: '' } })).toEqual({ mode: 'append', key: '' });
  });

  it.each([
    ['no paging', {}],
    ['null paging', { paging: null }],
    ['an unknown mode', { paging: { mode: 'infinite', key: '/id' } }],
    ['a key that is not a pointer', { paging: { mode: 'append', key: 'id' } }],
    ['a non-string key', { paging: { mode: 'append', key: 3 } }],
  ])('is null for %s', (_name, definition) => {
    expect(kindPaging(definition)).toBeNull();
  });
});

describe('canonicalKey', () => {
  it('sorts object keys at every level and keeps array order', () => {
    expect(canonicalKey({ b: 1, a: { d: [2, 1], c: null } })).toBe(canonicalKey({ a: { c: null, d: [2, 1] }, b: 1 }));
    expect(canonicalKey([1, 2])).not.toBe(canonicalKey([2, 1]));
    expect(canonicalKey('1')).not.toBe(canonicalKey(1));
  });
});

describe('mergePages', () => {
  it('appends later records after the first page', () => {
    const merged = mergePages(append, [page({ id: 1 }, { id: 2 }), page({ id: 3 })]);
    expect(merged.map((r) => r['id'])).toEqual([1, 2, 3]);
  });

  it('shows a record whose key repeats once, at its first position, with the later value', () => {
    const merged = mergePages(append, [
      page({ id: 1, v: 'a' }, { id: 2, v: 'b' }, { id: 3, v: 'old' }),
      page({ id: 3, v: 'new' }, { id: 4, v: 'd' }),
    ]);
    expect(merged).toEqual([{ id: 1, v: 'a' }, { id: 2, v: 'b' }, { id: 3, v: 'new' }, { id: 4, v: 'd' }]);
  });

  it('matches object keys regardless of key order', () => {
    const merged = mergePages({ mode: 'append', key: '/ref' }, [
      page({ ref: { a: 1, b: 2 }, v: 1 }),
      page({ ref: { b: 2, a: 1 }, v: 2 }),
    ]);
    expect(merged).toEqual([{ ref: { b: 2, a: 1 }, v: 2 }]);
  });

  it('adds a record whose key resolves to nothing, without a key', () => {
    const merged = mergePages(append, [page({ id: 1 }, { name: 'x' }), page({ name: 'x' })]);
    expect(merged).toHaveLength(3);
  });

  it('takes a malformed key pointer as resolving to nothing', () => {
    expect(mergePages({ mode: 'append', key: '/a~2' }, [page({ a: 1 }), page({ a: 1 })])).toHaveLength(2);
  });

  it('draws the latest page alone in snapshot mode, deduplicated', () => {
    const merged = mergePages(snapshot, [page({ id: 1 }), page({ id: 2 }, { id: 2 }, { id: 3 })]);
    expect(merged.map((r) => r['id'])).toEqual([2, 3]);
  });
});

describe('laterPagesOf', () => {
  const drawn = (first = pageContent('10', [issue(1), issue(2)], 'c2'), kind = PAGED_LIST_KIND('append')) =>
    drawnFirstPage('10', first, { kind }).state.plugin.drawn;
  const view = (
    pages: Partial<ReturnType<typeof initialLaterPages>>,
    options: { first?: ReturnType<typeof pageContent>; announcement?: ReturnType<typeof pagedAnnouncement> | null; connected?: boolean } = {},
  ) => laterPagesOf({
    drawn: drawn(options.first),
    announcement: options.announcement === undefined ? pagedAnnouncement('10') : options.announcement,
    pages: { ...initialLaterPages(), ...pages },
    session: 1,
    connected: options.connected ?? true,
  });
  const held = (id: string, ...records: object[]) => ({ resultId: id as DecimalU64, result: pageContent(id, records as never, null).result });

  it('is null without a View draw or without paging', () => {
    expect(laterPagesOf({ drawn: null, announcement: null, pages: initialLaterPages(), session: 1, connected: true })).toBeNull();
    expect(laterPagesOf({
      drawn: drawn(undefined, { view: { node: 'list', item: { node: 'text', value: '/title' } } }),
      announcement: pagedAnnouncement('10'), pages: initialLaterPages(), session: 1, connected: true,
    })).toBeNull();
  });

  it('offers Load more on the first page when it has a next cursor', () => {
    expect(view({})).toMatchObject({ offer: 'c2', tail: '10', control: 'more', more: true, loaded: 2, missing: false, waiting: false });
  });

  it('offers nothing on the last page and shows no control', () => {
    expect(view({}, { first: pageContent('10', [issue(1)], null) })).toMatchObject({ offer: null, control: null, more: false });
  });

  it('reads a missing page envelope as the end', () => {
    const first = pageContent('10', [issue(1)], null);
    delete (first.result as { page?: unknown }).page;
    expect(view({}, { first })).toMatchObject({ offer: null, control: null, more: false });
  });

  it('draws the held prefix and offers the last held page cursor', () => {
    const later = pageContent('11', [issue(2), issue(3)], 'c3');
    expect(view({
      announced: ['11' as DecimalU64],
      held: [{ resultId: '11' as DecimalU64, result: later.result }],
    })).toMatchObject({ offer: 'c3', tail: '11', loaded: 3, control: 'more' });
  });

  it('stops the prefix at an unpulled page and says loading', () => {
    const result = view({ announced: ['11', '12'] as DecimalU64[], held: [held('12', issue(9))] });
    expect(result).toMatchObject({ tail: '10', waiting: true, control: 'loading', loaded: 2, more: true });
  });

  it('stops the prefix at a gone page, with no control past it', () => {
    const result = view({ announced: ['11', '12'] as DecimalU64[], gone: ['11' as DecimalU64], held: [held('12', issue(9))] });
    expect(result).toMatchObject({ missing: true, control: null, loaded: 2 });
  });

  it('reports truncation without an offer', () => {
    const first = pageContent('10', [issue(1)], 'c2', true);
    expect(view({}, { first })).toMatchObject({ truncated: true, offer: null, control: null });
  });

  it('gives each drawn record the identity of its row, in the same order', () => {
    const later = held('11', issue(3), issue(1, 'again'), { title: 'keyless' });
    expect(view({ announced: ['11' as DecimalU64], held: [later] })!.keys).toEqual(['1', '2', '3', null]);
  });

  it('is loading while a request or a published page is awaited', () => {
    expect(view({ request: {
      token: 1, cursor: 'c2', base: '10' as DecimalU64, tail: '10' as DecimalU64, session: 1, announcement: pagedAnnouncement('10'),
    } })?.control).toBe('loading');
    expect(view({ awaiting: '11' as DecimalU64 })).toMatchObject({ control: 'loading', more: true });
  });

  it('freezes with no control while a newer first page is announced', () => {
    expect(view({}, { announcement: pagedAnnouncement('20') })).toMatchObject({ newer: true, control: null, loaded: 2 });
  });

  it('has no control while disconnected', () => {
    expect(view({}, { connected: false })?.control).toBeNull();
  });

  it('knows a table from the kind view', () => {
    const table = laterPagesOf({
      drawn: drawn(undefined, PAGED_TABLE_KIND('append')), announcement: pagedAnnouncement('10'),
      pages: initialLaterPages(), session: 1, connected: true,
    });
    expect(table?.hasTable).toBe(true);
    expect(view({})?.hasTable).toBe(false);
  });
});
