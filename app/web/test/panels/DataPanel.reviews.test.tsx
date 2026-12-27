// @vitest-environment jsdom
/** #488: Reviews in a Local changes panel: its button and states, and the threads it puts on the files. */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import branchKind from '../../../../crates/combined/src/core/kinds/branch-review.json';
import type { DecimalU64, HostId } from '../../src/model/ids';
import {
  type ChangesReviews, type PanelResultContent, type PluginEntry, type ScalarValue, type SettingsListing,
  type SpacePlugins,
} from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import type { PageAttempts } from '../../src/panels/laterPages';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { file, layOut, settle } from '../support/diffPanel';
import { CHANGES_PANEL, DIFF_KIND, changesAnnouncement, changesPage, changesSummary } from '../support/localChanges';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { reviewed, thread } from '../support/reviewThreads';

const HOST = 'host-1' as HostId;
const SPACE = '/work';
const HANDLE = '@reviews/branch';
const KIND_HASH = 'b4'.repeat(32);
const TYPE = 'github@2/branch-review';

const settings = (chosen?: ScalarValue, base?: string): SettingsListing => ({
  state: 'loaded', reason: null,
  values: new Map<string, ScalarValue>([
    ...(chosen === undefined ? [] : [['git.reviews', chosen] as const]),
    ...(base === undefined ? [] : [['git.base', base] as const]),
  ]),
});

const entry = (name: string, title: string, fills = 'combine@1/branch-review'): PluginEntry => ({
  name, major: 2, release: '2.3.0', scope: 'host', description: null, availability: 'available', message: null,
  types: [{ reference: `${name}@2/branch-review`, panelType: 'branch-review', title, produces: 'combine/diff@1', fills, params: [] }],
});
const listed = (...plugins: PluginEntry[]): SpacePlugins => ({ space: SPACE, plugins, skipped: [], settings: settings() });

const view = (resultId: string | null, over: Partial<NonNullable<ChangesReviews['view']>> = {}, errors = 0): ChangesReviews => ({
  space: SPACE,
  branch: 'topic',
  error: null,
  worktrees: [],
  view: {
    panel: HANDLE, title: 'Reviews', state: 'validated', error: null,
    plugin: {
      reference: TYPE, kind: { id: 'combine/branch-review', hash: KIND_HASH }, refresh: null, manifestHash: 'm',
      announcement: resultId === null ? null : { ...changesAnnouncement(resultId), errors },
    },
    ...over,
  },
});

const quoted = (text: string) => ({ text, changed: false, cut: false });
/** A thread of the pull request on its line `line N`, with the three above it. */
const on = (id: string, text: string, resolved = false) => {
  const end = Number(/\d+$/.exec(text)![0]);
  return thread(id, end, {
    resolved, was: { start: end, end, lines: [quoted(text)], before: [3, 2, 1].map((back) => quoted(`line ${end - back}`)) },
  });
};
const theirs = (path: string, ...items: ReturnType<typeof on>[]) =>
  reviewed({ path, status: 'Modified', additions: 0, deletions: 0, patch: '' }, items) as unknown as JsonObject;

const reviewsContent = (panel: string, resultId: string, records: JsonObject[]): PanelResultContent => ({
  space: SPACE, panel, resultId: resultId as DecimalU64, descriptorHash: 'h', kindHash: KIND_HASH,
  descriptor: parseDescriptor({ record_type: 'combine/diff@1' })!,
  result: parseResult({ records })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  forgetPanelView(HOST, SPACE, CHANGES_PANEL);
});

interface Shown {
  chosen: ScalarValue | undefined;
  announced: ChangesReviews | null;
  plugins: SpacePlugins | null;
  connected: boolean;
  branch: string | null;
  /** The worktree chosen for the panel, and the one its result is of. */
  worktree: string | undefined;
  readIn: string | undefined;
  prefix: string;
  localId: string;
  /** `git.base`, and the base the result names. */
  base: string | undefined;
  compared: string;
}

function mount(over: Partial<Shown> = {}, truncated = false) {
  const layout = layOut();
  const port = new MemoryPanelPort();
  const opened = new MemoryOpenUrlPort();
  const approve = vi.fn();
  let shown: Shown = {
    chosen: TYPE, announced: null, plugins: listed(entry('github', 'Branch reviews')), connected: true,
    branch: 'topic', worktree: undefined, readIn: undefined, prefix: '', localId: '10', base: undefined, compared: 'origin/main', ...over,
  };
  let summary = changesSummary(changesAnnouncement('10'));
  const pageAttempts = {
    canAuto: () => false, startAuto: () => false, startButton: () => true, isLive: () => true,
    currentFirstPage: () => summary.plugin?.announcement ?? null,
  } as unknown as PageAttempts;
  const element = () => {
    summary = changesSummary(changesAnnouncement(shown.localId, {
      branch: shown.branch, base: shown.compared, ...(shown.prefix === '' ? {} : { prefix: shown.prefix }),
      ...(shown.readIn === undefined ? {} : { worktree: shown.readIn }),
    }));
    if (shown.worktree !== undefined) summary = { ...summary, plugin: { ...summary.plugin!, worktree: shown.worktree } };
    const props: DataPanelProps = {
      hostId: HOST, space: SPACE, panelId: CHANGES_PANEL, focused: false, session: 1, nativeSession: '7' as DecimalU64,
      port, pageAttempts, connected: shown.connected, settings: shown.connected ? settings(shown.chosen, shown.base) : null, storedView: null,
      now: () => 2_000, openUrlPort: opened, onReviewApprove: approve,
      reviews: { announced: shown.announced, plugins: shown.connected ? shown.plugins : null },
      entry: { kind: 'listed', summary },
    };
    return <DataPanel {...props} />;
  };
  const rendered = render(element());
  const sends = () => port.resultSends.filter(({ panel }) => panel.startsWith('@reviews/'));
  const harness = {
    port,
    opened,
    approve,
    sends,
    show(next: Partial<Shown>) {
      shown = { ...shown, ...next };
      rendered.rerender(element());
    },
    /** The local changes arrive and are drawn. */
    async local(records: JsonObject[] = [file(1, 20)]) {
      const send = await waitFor(() => {
        const found = port.resultSends.find(({ panel }) => panel === CHANGES_PANEL);
        expect(found).toBeDefined();
        return found!;
      });
      await act(async () => send.resolve(changesPage(SPACE, send.resultId, records, truncated)));
      await act(async () => port.kindSends.find(({ hash }) => hash !== KIND_HASH)?.resolve(DIFF_KIND));
      settle(layout);
    },
    /** The host answers the newest read of the view's result. */
    async theirs(records: JsonObject[]) {
      const send = sends().at(-1)!;
      await act(async () => {
        port.kindSends.filter(({ hash }) => hash === KIND_HASH).at(-1)!.resolve(branchKind as unknown as JsonObject);
        send.resolve(reviewsContent(send.panel, send.resultId, records));
      });
      settle(layout);
    },
  };
  return harness;
}

const bar = () => within(screen.getByTestId('changes-bar'));
const button = (name: string | RegExp) => bar().getByRole('button', { name });
const card = () => screen.queryAllByRole('group', { name: /^Review thread by alice on new line 9/ })[0] ?? null;

async function drawn(records = [theirs('src/file-1.ts', on('a', 'line 9'))], over: Partial<Shown> = {}, truncated = false) {
  const panel = mount({ announced: view('20'), ...over }, truncated);
  await panel.local();
  await panel.theirs(records);
  return panel;
}

describe('turning Reviews on and off', () => {
  it('with one panel type, saves it at once', async () => {
    const panel = mount({ chosen: undefined });
    await panel.local();
    fireEvent.click(button('Reviews'));
    expect(panel.port.saves.map(({ key, value, expected }) => [key, value, expected])).toEqual([['git.reviews', TYPE, null]]);
    expect(panel.sends()).toEqual([]);
  });

  it('with several, asks which', async () => {
    const panel = mount({
      chosen: '', plugins: listed(entry('github', 'Branch reviews'), entry('other', 'Reviews'), entry('third', 'Diff', 'combine@1/diff')),
    });
    fireEvent.click(button('Reviews'));
    expect(screen.getAllByRole('menuitemradio').map((each) => each.textContent))
      .toEqual(['Branch reviews (github)', 'Reviews (other)', 'Off']);
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Reviews (other)' }));
    expect(panel.port.saves.map(({ value, expected }) => [value, expected])).toEqual([['other@2/branch-review', '']]);
  });

  it('with none, says so and saves nothing', () => {
    const panel = mount({ chosen: undefined, plugins: listed() });
    fireEvent.click(button('Reviews'));
    expect(screen.getByText('No installed plugin shows branch reviews. GitHub 2.3 does.')).toBeTruthy();
    expect(panel.port.saves).toEqual([]);
  });

  it('waits for the plugin list', () => {
    mount({ chosen: undefined, plugins: null });
    expect(button('Reviews').getAttribute('aria-disabled')).toBe('true');
  });

  it('turns off from the menu, and the threads go', async () => {
    const panel = await drawn();
    fireEvent.click(button(/^Reviews:/));
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Off' }));
    expect(panel.port.saves.map(({ value, expected }) => [value, expected])).toEqual([['', TYPE]]);
    panel.show({ chosen: '' });
    expect(card()).toBeNull();
    expect(button('Reviews')).toBeTruthy();
  });

  it('says why a save was refused', async () => {
    const panel = mount({ chosen: undefined });
    fireEvent.click(button('Reviews'));
    await act(async () => panel.port.saves[0]!.reject(Object.assign(new Error('busy'), { code: 'busy' }) as never));
    expect(screen.getByRole('alert').textContent).toBe('Couldn\'t change Reviews: busy');
  });
});

describe('the bar\'s menus and focus', () => {
  it('gives the focus back to Reviews, and Compared with opens from its menu', async () => {
    const panel = await drawn();
    fireEvent.click(button(/^Reviews:/));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(document.activeElement).toBe(button(/^Reviews:/));
    fireEvent.click(button(/^Reviews:/));
    fireEvent.click(button(/^Compared with/));
    expect(screen.getAllByRole('menu').map((menu) => menu.getAttribute('aria-label'))).toEqual(['Compare with']);
    expect(panel.port.saves).toEqual([]);
  });

  it('keeps what was typed for the base', async () => {
    await drawn();
    fireEvent.click(button(/^Compared with/));
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Another branch or commit…' }));
    fireEvent.change(screen.getByRole('textbox'), { target: { value: 'release/7' } });
    fireEvent.click(button(/^Reviews:/));
    expect(screen.getByRole<HTMLInputElement>('textbox').value).toBe('release/7');
  });

  it('gives the focus to Reviews when Review and approve goes', async () => {
    const panel = mount({ announced: view(null, { state: 'untrusted' }) });
    await panel.local();
    button('Review and approve').focus();
    panel.show({ announced: view(null) });
    expect(document.activeElement).toBe(button('Reviews: reading…'));
  });

  it.each(['Branch reviews (github)', 'Off'])('gives the focus to Reviews when the host goes with it on %s', async (name) => {
    const panel = await drawn();
    fireEvent.click(button(/^Reviews:/));
    screen.getByRole('menuitemradio', { name }).focus();
    panel.show({ connected: false });
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(button(/^Reviews:/));
  });

  it('drops the refusal once the setting changes again', async () => {
    const panel = mount({ chosen: undefined });
    fireEvent.click(button('Reviews'));
    await act(async () => panel.port.saves[0]!.reject(Object.assign(new Error('taken'), { code: 'setting_conflict' }) as never));
    expect(screen.getByRole('alert')).toBeTruthy();
    panel.show({ chosen: 'other@2/branch-review' });
    expect(screen.getByRole('alert')).toBeTruthy();
    panel.show({ chosen: TYPE });
    expect(screen.queryByRole('alert')).toBeNull();
  });
});

describe('the bar says how the view is, and none of it touches the diff', () => {
  const rows = () => screen.getByTestId('view-list').querySelectorAll('li.combine-view__list-item').length;

  it('reading, a setting that names nothing, and a view that failed', async () => {
    const panel = mount();
    await panel.local();
    expect(button('Reviews: reading…')).toBeTruthy();
    panel.show({ announced: { space: SPACE, branch: null, view: null, worktrees: [], error: { code: 'x', message: 'names no panel type', line: null, column: null, snippet: null } } });
    expect(button('Couldn\'t load reviews').title).toBe('names no panel type');
    panel.show({ announced: view(null, { state: 'failed', error: { code: 'x', message: 'gh is signed out', line: null, column: null, snippet: null } }) });
    expect(button('Couldn\'t load reviews').title).toBe('gh is signed out');
    expect(rows()).toBe(1);
  });

  it('an unapproved view offers the usual review', async () => {
    const panel = mount({ announced: view(null, { state: 'untrusted' }) });
    await panel.local();
    expect(button('Reviews need your approval')).toBeTruthy();
    fireEvent.click(button('Review and approve'));
    expect(panel.approve).toHaveBeenCalledWith(HANDLE);
    expect(panel.sends()).toEqual([]);
  });

  it('a result with an error in it, or one that can\'t be read', async () => {
    const panel = mount({ announced: view('20', {}, 1) });
    await panel.local();
    expect(button('Couldn\'t load reviews')).toBeTruthy();
    // Nothing of a result with an error is read.
    expect(panel.sends()).toEqual([]);
    panel.show({ announced: view('21') });
    await waitFor(() => expect(panel.sends()).toHaveLength(1));
    await act(async () => panel.sends()[0]!.reject(Object.assign(new Error('the result is gone'), { code: 'x' }) as never));
    expect(button('Couldn\'t load reviews').title).toBe('the result is gone');
    expect(rows()).toBe(1);
  });

  it('open threads, with the pull request as a link', async () => {
    const panel = await drawn([theirs('src/file-1.ts', on('a', 'line 9'), on('b', 'line 8', true))]);
    expect(button('Reviews: 1 open')).toBeTruthy();
    fireEvent.click(button('Pull request #12, in the browser'));
    expect(panel.opened.urls).toEqual(['https://example.com/pull/12']);
    expect(card()).toBeTruthy();
  });

  it('none open, with and without threads', async () => {
    await drawn([theirs('src/file-1.ts', on('a', 'line 9', true))]);
    expect(button('Reviews: none open')).toBeTruthy();
    expect(bar().getByRole('button', { name: /Pull request #12/ })).toBeTruthy();
    cleanup();
    vi.restoreAllMocks();
    await drawn([]);
    expect(button('Reviews: no pull request or comments').title)
      .toBe('There is no open pull request for topic, or nobody has commented on its files.');
    expect(bar().queryByRole('button', { name: /Pull request/ })).toBeNull();
  });
});

describe('a panel that shows another worktree', () => {
  const OTHER = '/trees/fix-login';
  const OTHER_HANDLE = '@reviews/0123456789abcdef';
  const problem = (message: string) => ({ code: 'plugin_unavailable', message, line: null, column: null, snippet: null });
  /** What the host says of the space's folder, and of `OTHER` on `branch`. */
  const beside = (own: ChangesReviews, theirs: ChangesReviews | null, branch = 'fix'): ChangesReviews => ({
    ...own,
    worktrees: theirs === null ? [] : [{
      worktree: OTHER, branch, error: theirs.error, view: theirs.view === null ? null : { ...theirs.view, panel: OTHER_HANDLE },
    }],
  });
  const there = { worktree: OTHER, readIn: OTHER, branch: 'fix' };

  it('has the threads of that worktree\'s view, not the folder\'s', async () => {
    const panel = await drawn(undefined, { ...there, announced: beside(view('20'), view('30')) });
    expect(panel.sends().map(({ panel: handle, resultId }) => [handle, resultId])).toEqual([[OTHER_HANDLE, '30']]);
    expect(card()).toBeTruthy();
    expect(button('Reviews: 1 open')).toBeTruthy();
  });

  it('waits for a view of its own while the host has only the folder\'s', async () => {
    const panel = mount({ ...there, announced: view('20') });
    await panel.local();
    expect(button('Reviews: reading…')).toBeTruthy();
    expect(panel.sends()).toEqual([]);
  });

  it('draws none of the folder\'s threads while it is switched to, and none of its own once it is back', async () => {
    const panel = await drawn();
    // Chosen, and the folder's changes are still drawn.
    panel.show({ worktree: OTHER });
    expect(card()).toBeNull();
    // The worktree's threads come before its changes.
    panel.show({ announced: beside(view('20'), view('30')) });
    await panel.theirs([theirs('src/file-1.ts', on('a', 'line 9'))]);
    expect(card()).toBeNull();
    expect(button('Reviews: reading…')).toBeTruthy();
    panel.show({ readIn: OTHER, branch: 'fix', localId: '11' });
    const send = await waitFor(() => {
      const found = panel.port.resultSends.find(({ resultId }) => resultId === '11');
      expect(found).toBeDefined();
      return found!;
    });
    await act(async () => send.resolve(changesPage(SPACE, send.resultId, [file(1, 20)])));
    await act(async () => panel.port.kindSends.filter(({ hash }) => hash !== KIND_HASH).at(-1)!.resolve(DIFF_KIND));
    await waitFor(() => expect(card()).toBeTruthy());
    panel.show({ worktree: undefined });
    expect(card()).toBeNull();
  });

  it('drops an answer that comes after the switch', async () => {
    const panel = mount({ announced: beside(view('20'), view('30')) });
    await panel.local();
    const late = panel.sends()[0]!;
    panel.show({ worktree: OTHER });
    await act(async () => {
      panel.port.kindSends.filter(({ hash }) => hash === KIND_HASH).forEach((send) => send.resolve(branchKind as unknown as JsonObject));
      late.resolve(reviewsContent(HANDLE, '20', [theirs('src/file-1.ts', on('a', 'line 9'))]));
    });
    expect(card()).toBeNull();
    expect(button('Reviews: reading…')).toBeTruthy();
  });

  it('approves the view it has', async () => {
    const panel = mount({ ...there, announced: beside(view('20'), view(null, { state: 'untrusted' })) });
    await panel.local();
    fireEvent.click(button('Review and approve'));
    expect(panel.approve).toHaveBeenCalledWith(OTHER_HANDLE);
  });

  it.each([undefined, OTHER])('says that no branch is checked out in %s', async (worktree) => {
    const panel = mount({ worktree, readIn: worktree, branch: null });
    await panel.local();
    expect(button('Reviews: no branch checked out').title)
      .toBe('A commit is checked out here, not a branch, so there is no pull request to show the reviews of.');
  });

  it('says that its branch has no pull request or comments', async () => {
    await drawn([], { ...there, announced: beside(view('20'), view('30')) });
    expect(button('Reviews: no pull request or comments').title)
      .toBe('There is no open pull request for fix, or nobody has commented on its files.');
  });

  it.each(['This worktree is gone, so there are no reviews to show.', 'Reviews are shown for 4 other worktrees'])(
    'says why it has none: %s', async (message) => {
      const panel = await drawn(undefined, { ...there, announced: beside(view('20'), view('30')) });
      panel.show({ announced: { ...view('20'), worktrees: [{ worktree: OTHER, branch: null, view: null, error: problem(message) }] } });
      expect(card()).toBeNull();
      expect(button('Couldn\'t load reviews').title).toBe(message);
    });

  it('draws nothing of a branch that another panel of the worktree read first', async () => {
    // Two panels of one worktree, which only the newer read of saw the switch from `fix` to `next`.
    const slow = await drawn(undefined, { ...there, announced: beside(view('20'), view('30')) });
    expect(card()).toBeTruthy();
    slow.show({ announced: beside(view('20'), view('31'), 'next') });
    await slow.theirs([theirs('src/file-1.ts', on('a', 'line 9'))]);
    expect(card()).toBeNull();
    expect(button('Reviews: reading…')).toBeTruthy();
  });

  it('draws the reviews of the branch it read before another panel of the worktree', async () => {
    const quick = mount({ ...there, branch: 'next', announced: beside(view('20'), view('31'), 'next') });
    await quick.local();
    await quick.theirs([theirs('src/file-1.ts', on('a', 'line 9'))]);
    expect(card()).toBeTruthy();
  });

  it('keeps its threads while the host is away', async () => {
    const panel = await drawn(undefined, { ...there, announced: beside(view('20'), view('30')) });
    panel.show({ connected: false, announced: null });
    expect(card()).toBeTruthy();
    panel.show({ connected: true, announced: view('20') });
    expect(card()).toBeTruthy();
    panel.show({ announced: beside(view('20'), view(null)) });
    panel.show({ announced: beside(view('20'), view('31')) });
    await panel.theirs([]);
    expect(card()).toBeNull();
  });
});

describe('the threads follow the view', () => {
  it('a branch switch starts a new view, and the old threads go at once', async () => {
    const panel = await drawn();
    panel.show({ announced: view(null) });
    expect(card()).toBeNull();
    expect(button('Reviews: reading…')).toBeTruthy();
  });

  it('a new watch that says nothing has none', async () => {
    const panel = await drawn();
    panel.show({ announced: null });
    expect(card()).toBeNull();
  });

  it('a run that read the same leaves the cards as they are', async () => {
    const records = [theirs('src/file-1.ts', on('a', 'line 9'))];
    const panel = await drawn(records);
    const before = card();
    panel.show({ announced: view('21') });
    expect(card()).toBe(before);
    await panel.theirs(records);
    expect(card()).toBe(before);
    panel.show({ announced: view('22') });
    await panel.theirs([theirs('src/file-1.ts', on('a', 'line 9'), on('b', 'line 8'))]);
    expect(button('Reviews: 2 open')).toBeTruthy();
  });

  it('a lost connection keeps what is drawn, though the settings and the view are gone', async () => {
    const panel = await drawn();
    panel.show({ connected: false, announced: null });
    expect(card()).toBeTruthy();
    expect(button('Reviews: 1 open')).toBeTruthy();
  });

  it('a read that fails takes the earlier threads with it', async () => {
    const panel = await drawn();
    panel.show({ announced: view('21') });
    expect(card()).toBeTruthy();
    await act(async () => panel.sends().at(-1)!.reject(Object.assign(new Error('gone'), { code: 'x' }) as never));
    expect(card()).toBeNull();
    expect(button('Couldn\'t load reviews')).toBeTruthy();
  });

  it.each([
    ['a result with an error', view('21', {}, 1)],
    ['a view that failed', view('20', { state: 'failed', error: { code: 'x', message: 'no', line: null, column: null, snippet: null } })],
    ['a setting that names nothing', { space: SPACE, branch: null, view: null, worktrees: [], error: { code: 'x', message: 'no', line: null, column: null, snippet: null } }],
  ] as [string, ChangesReviews][])('%s takes them too', async (_, announced) => {
    const panel = await drawn();
    panel.show({ announced });
    expect(card()).toBeNull();
    expect(button('Couldn\'t load reviews')).toBeTruthy();
  });

  it('another view chosen draws none of the old one\'s, before the daemon says so or after', async () => {
    const panel = await drawn();
    panel.show({ chosen: 'other@2/branch-review' });
    expect(card()).toBeNull();
    const other = view('30');
    other.view!.plugin.reference = 'other@2/branch-review';
    panel.show({ announced: other });
    expect(card()).toBeNull();
    expect(button('Reviews: reading…')).toBeTruthy();
  });

  it('another branch checked out draws none of the old branch\'s', async () => {
    const panel = await drawn();
    panel.show({ branch: 'next', localId: '11' });
    const send = await waitFor(() => {
      const found = panel.port.resultSends.find(({ resultId }) => resultId === '11');
      expect(found).toBeDefined();
      return found!;
    });
    await act(async () => send.resolve(changesPage(SPACE, send.resultId, [file(1, 20)])));
    expect(card()).toBeNull();
    expect(button('Reviews: reading…')).toBeTruthy();
    // The new branch's view reads the same: it is drawn all the same.
    panel.show({ announced: view(null) });
    panel.show({ announced: { ...view('40'), branch: 'next' } });
    await panel.theirs([theirs('src/file-1.ts', on('a', 'line 9'))]);
    expect(card()).toBeTruthy();
  });

  it('the new branch\'s reviews that come before its changes wait for them', async () => {
    const panel = await drawn();
    panel.show({ branch: 'next', localId: '11' });
    panel.show({ announced: view(null) });
    panel.show({ announced: { ...view('40'), branch: 'next' } });
    await panel.theirs([theirs('src/file-1.ts', on('a', 'line 9'))]);
    // The old branch's changes are still the ones drawn.
    expect(card()).toBeNull();
    expect(button('Reviews: reading…')).toBeTruthy();
    const send = await waitFor(() => {
      const found = panel.port.resultSends.find(({ resultId }) => resultId === '11');
      expect(found).toBeDefined();
      return found!;
    });
    await act(async () => send.resolve(changesPage(SPACE, send.resultId, [file(1, 20)])));
    await waitFor(() => expect(card()).toBeTruthy());
    expect(button('Reviews: 1 open')).toBeTruthy();
    expect(panel.sends()).toHaveLength(2);
  });

  it('a host that is back keeps them until the view has a result, without a blink', async () => {
    const panel = await drawn();
    const before = card();
    panel.show({ connected: false, announced: null });
    for (const announced of [null, view(null)]) {
      panel.show({ connected: true, announced });
      expect(card()).toBe(before);
      expect(button('Reviews: 1 open')).toBeTruthy();
    }
    panel.show({ announced: view('30') });
    expect(card()).toBe(before);
    await panel.theirs([theirs('src/file-1.ts', on('a', 'line 9'), on('b', 'line 8'))]);
    expect(button('Reviews: 2 open')).toBeTruthy();
    // From here a new view takes them at once again.
    panel.show({ announced: view(null) });
    expect(card()).toBeNull();
  });

  it.each([
    ['an unapproved view', view(null, { state: 'untrusted' })],
    ['a view that failed', view(null, { state: 'failed', error: { code: 'x', message: 'no', line: null, column: null, snippet: null } })],
  ] as const)('a host that is back with %s takes them', async (_, announced) => {
    const panel = await drawn();
    panel.show({ connected: false, announced: null });
    panel.show({ connected: true, announced });
    expect(card()).toBeNull();
  });

  it.each([
    ['automatic', undefined, 'origin/main', true],
    ['automatic, with only `HEAD` to compare with', '', 'HEAD', false],
    ['the last commit', 'HEAD', 'HEAD', false],
    ['one before it', 'HEAD~1', 'HEAD~1', false],
    ['the branch\'s own remote', 'origin/topic', 'origin/topic', false],
    ['a commit', '1a2b3c4', '1a2b3c4', false],
  ] as const)('where the base is %s, a line added here counts as theirs: %s', async (_, base, compared, counts) => {
    const panel = mount({ announced: view('20'), base, compared });
    await panel.local([{ path: 'src/file-1.ts', patch: '@@ -6,3 +6,4 @@\n line 6\n+line 7\n line 8\n line 9\n' }]);
    await panel.theirs([theirs('src/file-1.ts', on('a', 'line 9'))]);
    expect(screen.queryByText('Not in these changes') === null).toBe(counts);
  });

  it('a result drawn when the base turns automatic is still held to the named one', async () => {
    const added = [{ path: 'src/file-1.ts', patch: '@@ -6,3 +6,4 @@\n line 6\n+line 7\n line 8\n line 9\n' }];
    const panel = mount({ announced: view('20'), base: 'v1', compared: 'v1' });
    await panel.local(added);
    await panel.theirs([theirs('src/file-1.ts', on('a', 'line 9'))]);
    panel.show({ base: '' });
    expect(screen.getByText('Not in these changes')).toBeTruthy();
    panel.show({ connected: false });
    expect(screen.getByText('Not in these changes')).toBeTruthy();
    panel.show({ connected: true, localId: '11', compared: 'origin/main' });
    const send = await waitFor(() => {
      const found = panel.port.resultSends.find(({ resultId }) => resultId === '11');
      expect(found).toBeDefined();
      return found!;
    });
    await act(async () => send.resolve(changesPage(SPACE, send.resultId, added)));
    await waitFor(() => expect(screen.queryByText('Not in these changes')).toBeNull());
  });

  it('counts the threads outside the folder, and says when those loaded aren\'t all', async () => {
    const root = theirs('README.md', on('r', 'line 9'), on('s', 'line 8'));
    const mine = theirs('app/src/file-1.ts', on('a', 'line 9', true));
    (mine['threads'] as JsonObject)['all'] = { total: 140, loaded: 3 };
    await drawn([mine, root], { prefix: 'app/' });
    expect(button('Reviews: none open in those loaded')).toBeTruthy();
    expect(screen.getByTestId('changes-bar').textContent).toContain('2 more outside this folder');
    expect(screen.queryByText('README.md')).toBeNull();
  });

  it('links only to a pull request\'s page', async () => {
    const bad = on('a', 'line 9');
    bad.url = 'https://[bad/pull/1#x';
    await drawn([theirs('src/file-1.ts', bad)]);
    expect(bar().queryByRole('button', { name: /Pull request/ })).toBeNull();
  });

  it('a diff cut for its size doesn\'t say a file has no change', async () => {
    await drawn([theirs('src/gone.ts', on('a', 'line 9'))], {}, true);
    expect(screen.getByText('Not among the files shown')).toBeTruthy();
    expect(screen.queryByText('No changes here')).toBeNull();
  });
});
