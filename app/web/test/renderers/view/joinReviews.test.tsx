// @vitest-environment jsdom
/** #488: the reviewers' threads of the branch's pull request, on the files of the local changes. */
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { threadAnchor } from '../../../src/renderers/view/addressThread';
import { bindView, type BoundDiff, type BoundNode, type BoundThread } from '../../../src/renderers/view/binder';
import { isAbsent } from '../../../src/renderers/view/diffList';
import { inFolder, joinReviews, placeThreads, reviewsOf } from '../../../src/renderers/view/reviewThreads';
import { View } from '../../../src/renderers/view/View';
import { DIFFS, file, patch, settle, layOut } from '../../support/diffPanel';
import { reviewed, REVIEWED, thread, unplaced } from '../../support/reviewThreads';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const BRANCH = { ...REVIEWED, empty: { node: 'empty', text: 'none' } };
const LOCAL = { ...DIFFS, empty: { node: 'empty', text: 'No changes' } };

const bound = (view: unknown, records: readonly unknown[]): BoundNode | null => {
  const result = bindView(view, records, { now_ms: 0, zone: () => 0 }, true);
  if (!result.ok) throw new Error('not bound');
  return result.tree;
};
/** A record of the branch's reviews: no patch, only threads. */
const theirs = (path: string, ...items: BoundThread[]) =>
  reviewed({ path, status: 'Modified', additions: 0, deletions: 0, patch: '' }, items);
const quoted = (text: string) => ({ text, changed: false, cut: false });
/**
 * A thread on these lines of the pull request, with the three above them in its hunk. A quote of
 * `line N` is on the pull request's line N.
 */
const on = (id: string, lines: readonly string[], over: Partial<BoundThread> = {}, above?: readonly string[]) => {
  const end = Number(/\d+$/.exec(lines.at(-1)!)?.[0] ?? 9);
  const first = end - lines.length + 1;
  return thread(id, over.end ?? end, {
    was: {
      start: first, end, lines: lines.map(quoted),
      before: (above ?? [3, 2, 1].map((back) => `line ${first - back}`)).map(quoted),
    },
    ...over,
  });
};

/** As the built-in kind draws local changes: with what a renamed file was. */
const NAMED = { ...LOCAL, item: { ...LOCAL.item, old_path: '/old_path', status: '/status' } };
const joined = (local: readonly unknown[], reviews: readonly unknown[], complete = true): BoundDiff[] => {
  const tree = joinReviews(bound(NAMED, local), bound(BRANCH, reviews), complete);
  return tree?.node === 'list' ? tree.items.map(({ item }) => item as BoundDiff) : [];
};
const of = (items: BoundThread[], text = patch(20)) =>
  placeThreads(joined([{ path: 'src/a.ts', patch: text }], [theirs('src/a.ts', ...items)])[0]!);

describe('a thread is where its whole quote is, once, on its side', () => {
  it('under the local line, numbered as here', () => {
    const { placed, listed } = of([on('a', ['line 9', 'line 10'])]);
    expect(listed).toEqual([]);
    expect(placed.map(({ side, section, end, thread: { start } }) => [side, section, start, end])).toEqual([['new', 0, 9, 10]]);
    expect(of([on('a', ['old 5'], { side: 'old' })]).placed[0]?.end).toBe(5);
  });

  it('an outdated one too, and one of another line number', () => {
    const { start: _start, end: _end, ...outdated } = on('a', ['line 9'], { outdated: true });
    expect(of([outdated]).placed.map(({ end }) => end)).toEqual([9]);
  });

  const listedAs = (items: BoundThread[], text?: string) => of(items, text).listed.map(({ why }) => why);
  it('at the top when it is found twice, not found, on the other side or only in part', () => {
    const twice = '@@ -1,4 +1,4 @@\n top\n same\n top\n same\n';
    expect(listedAs([on('a', ['same'], {}, ['top'])], twice)).toEqual(['local']);
    expect(listedAs([on('a', ['not there'])])).toEqual(['local']);
    expect(listedAs([on('a', ['new 5'], { side: 'old' })])).toEqual(['local']);
    expect(listedAs([on('a', ['line 8', 'elsewhere'])])).toEqual(['local']);
  });

  it('at the top when the commented line was fixed and its twin is still there', () => {
    // Line 4 was `return null;` when alice wrote on it; the one in the other function still is.
    const fixed = '@@ -1,11 +1,11 @@\n function a() {\n   const x = one();\n   if (x) {\n-    return null;\n+    return x;\n'
      + '   }\n }\n \n function b() {\n   const y = two();\n   if (y) {\n     return null;\n   }\n';
    const hers = on('a', ['    return null;'], { end: 4 }, ['function a() {', '  const x = one();', '  if (x) {']);
    expect(listedAs([hers], fixed)).toEqual(['local']);
  });

  it('with a base that may hold their lines, only a block of unchanged lines is the one they saw', () => {
    const added = '@@ -1,2 +1,4 @@\n one\n+two\n+three\n four\n';
    const hers = on('a', ['three'], { end: 3 }, ['one', 'two']);
    const since = (strict: boolean) => {
      const tree = joinReviews(bound(LOCAL, [{ path: 'src/a.ts', patch: added }]),
        bound(BRANCH, [theirs('src/a.ts', hers)]), true, strict);
      return placeThreads(tree?.node === 'list' ? tree.items[0]!.item as BoundDiff : null!);
    };
    expect(since(false).placed.map(({ end }) => end)).toEqual([3]);
    expect(since(true).listed.map(({ why }) => why)).toEqual(['local']);
    const context = '@@ -1,4 +1,4 @@\n one\n two\n three\n-four\n+five\n';
    const tree = joinReviews(bound(LOCAL, [{ path: 'src/a.ts', patch: context }]),
      bound(BRANCH, [theirs('src/a.ts', hers, { ...hers, id: 'b', side: 'old',
        was: { ...hers.was!, lines: [{ text: 'three', changed: true, cut: false }] } })]), true, true);
    const found = placeThreads(tree?.node === 'list' ? tree.items[0]!.item as BoundDiff : null!);
    expect(found.placed.map(({ thread: { id } }) => id)).toEqual(['a']);
  });

  it('at the top when nothing above it proves which line it is, or it is far from the pull request\'s', () => {
    expect(listedAs([on('a', ['line 9'], {}, [])])).toEqual(['local']);
    expect(listedAs([on('a', ['end'], {}, ['}', '', '  });'])], '@@ -1,4 +1,4 @@\n }\n \n   });\n end\n')).toEqual(['local']);
    const far = on('a', ['line 9'], { end: 30 });
    expect(of([far]).placed.map(({ end }) => end)).toEqual([]);
    expect(of([on('a', ['line 9'], { end: 29 })]).placed.map(({ end }) => end)).toEqual([9]);
  });

  it('at the top when the quote is cut, blank, on the whole file or the file is cut off', () => {
    const cut = on('a', ['line 9']);
    cut.was!.lines[0]!.cut = true;
    expect(listedAs([cut])).toEqual(['local']);
    expect(listedAs([on('a', [''])], '@@ -1,2 +1,2 @@\n one\n \n')).toEqual(['local']);
    const { was: _was, ...whole } = unplaced('a');
    expect(listedAs([whole])).toEqual(['file']);
    const [node] = joined([{ path: 'src/a.ts', patch: patch(20) }], [theirs('src/a.ts', on('a', ['line 9']))]);
    expect(placeThreads({ ...node!, truncated: true }).placed).toEqual([]);
  });
});

describe('the files of the two results', () => {
  const local = [file(0, 20), file(1, 20)];
  const reviews = [theirs('src/file-1.ts', on('a', ['line 9'])), theirs('src/gone.ts', on('b', ['line 9']))];

  it('a file with no local change gets an entry after the others, which says so', () => {
    const files = joined(local, reviews);
    expect(files.map(({ path }) => path)).toEqual(['src/file-0.ts', 'src/file-1.ts', 'src/gone.ts']);
    expect(files.map(isAbsent)).toEqual([false, false, true]);
    expect(files[0]!.threads).toBeUndefined();
    expect(files[2]!.threads?.local?.absent).toBe('unchanged');
    expect(reviewsOf(files, true)?.open).toBe(2);
  });

  it('where not every changed file is loaded it doesn\'t claim there is no change', () => {
    expect(joined(local, reviews, false)[2]!.threads?.local?.absent).toBe('unseen');
  });

  it('with nothing changed here the entries stand alone', () => {
    expect(joined([], reviews).map(isAbsent)).toEqual([true, true]);
  });

  it('in a folder of the repository, takes the threads of its files and counts the others', () => {
    const of = (path: string, ...ids: string[]) => theirs(path, ...ids.map((id) => on(id, ['line 9'])));
    const raw = bound(BRANCH, [of('README.md', 'root', 'other'), of('app/README.md', 'mine'), of('app/src/a.ts', 'code')]);
    const { tree, outside } = inFolder(raw, 'app/');
    expect(outside).toBe(2);
    const merged = joinReviews(bound(LOCAL, [file(0, 20)].map((each) => ({ ...each, path: 'README.md' }))), tree, true);
    const files = merged?.node === 'list' ? merged.items.map(({ item }) => item as BoundDiff) : [];
    expect(files.map(({ path, threads }) => [path, threads?.items.map(({ id }) => id), threads?.local?.absent]))
      .toEqual([['README.md', ['mine'], undefined], ['src/a.ts', ['code'], 'unchanged']]);
    expect(inFolder(raw, '').tree).toBe(raw);
  });

  it('follows a file renamed here, not one copied', () => {
    const moved = (status: string) => joined(
      [{ ...file(1, 20), path: 'src/new.ts', old_path: 'src/file-1.ts', status }],
      [theirs('src/file-1.ts', on('a', ['line 9']))],
    ).map(({ path, threads }) => [path, threads?.items.length]);
    expect(moved('Renamed')).toEqual([['src/new.ts', 1]]);
    expect(moved('Copied')).toEqual([['src/new.ts', undefined], ['src/file-1.ts', 1]]);
  });

  it('with no threads the local tree is the same one', () => {
    const tree = bound(LOCAL, local);
    expect(joinReviews(tree, bound(BRANCH, []), true)).toBe(tree);
    expect(joinReviews(tree, null, true)).toBe(tree);
  });

  it('Address this takes the local lines, or for a listed thread the ones it was written on', () => {
    const [node] = joined(local.slice(1), reviews);
    const [placed] = placeThreads(node!).placed;
    const anchor = threadAnchor(node!, placed!.thread, placed!.section, null);
    expect(anchor).toMatchObject({ side: 'new', start: 9, end: 9, blob: 'b1b1b1b' });
    expect(anchor?.lines.map(({ text }) => text)).toEqual(['line 9']);
    expect(threadAnchor(node!, on('c', ['nowhere 41']), null, null)).toMatchObject({ start: 41, end: 41, blob: null });
  });
});

describe('drawn', () => {
  const local = [file(0, 20), file(1, 20)];
  const reviews = bound(BRANCH, [
    theirs('src/file-1.ts', on('here', ['line 9']), on('lost', ['not there'], { end: 30 })),
    theirs('src/gone.ts', on('gone', ['line 9'], { end: 41 })),
  ]);
  const join = (tree: BoundNode | null) => joinReviews(tree, reviews, true);

  it.each([640, 1200])('cards, notes and counts in a list and split view (%i wide)', async (width) => {
    const layout = layOut({ width });
    render(<View view={LOCAL} join={join} records={local} nowMs={0} zone={0} />);
    settle(layout);
    expect(await screen.findByRole('group', { name: /^Review thread by alice on new line 9, open/ })).toBeTruthy();
    expect(screen.getByRole('group', { name: /not in these changes/ }).textContent).toContain('Not in these changes');
    expect(screen.getByText('No changes here')).toBeTruthy();
    expect(screen.getByText(/3 open/)).toBeTruthy();
    if (width === 1200) {
      const tree = screen.getByRole('tree');
      expect(within(tree).getByRole('treeitem', { name: /gone\.ts.*[Nn]o changes here/ })).toBeTruthy();
    }
  });

  it('nothing changed here: the entries take the place of the empty text', () => {
    render(<View view={LOCAL} join={join} records={[]} nowMs={0} zone={0} />);
    expect(screen.queryByText('No changes')).toBeNull();
    expect(screen.getAllByText('No changes here')).toHaveLength(2);
  });
});
