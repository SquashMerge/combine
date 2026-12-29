/** The tile of a page that a plugin draws (#554): whose it is, and what stands there while it can't be shown. */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import type { PageSummary, PanelSummary, SpacePlugins } from '../../src/model/panels';
import type { PageEvent, PageProblem } from '../../src/model/webPage';
import { WebPages } from '../../src/panels/webPages';
import type { PluginPageActions } from '../../src/shell/PluginPage';
import { WebPage } from '../../src/shell/WebPage';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';
import { HOST_A } from '../support/snapshots';

const HOST = { name: 'studio', connected: true };
const PAGE = { hostId: HOST_A, space: '/work', panel: 'items' };
const n = (value: number): DecimalU64 => String(value) as DecimalU64;
const LOADED: PageEvent = { type: 'loaded', version: 'v1', hosts: [] };
const NOT_ENFORCED: PageProblem = { type: 'not_enforced', text: 'no content rules' };
const NO_ENGINE: PageProblem = { type: 'not_supported', why: { type: 'platform' } };

const info = (change: Partial<PageSummary> = {}): PageSummary => ({
  version: 'v1', hosts: [], files: n(3), bytes: n(20_480), madeHere: true, ask: null, newHosts: [], changed: [], changedMore: n(0), problem: null,
  plugin: { withoutPages: 'layers' }, ...change,
});
const panel = (page: Partial<PageSummary> | null = {}, change: Partial<PanelSummary> = {}): PanelSummary => ({
  id: 'items', title: 'Work items', renderer: 'records', revision: n(1), state: 'validated', error: null, createdBy: { type: 'user' }, lifetime: 'persistent',
  plugin: { reference: 'acme@1/items', kind: null, refresh: null, manifestHash: null, announcement: null },
  ...(page === null ? {} : { page: info(page) }), ...change,
});
const PLUGINS: SpacePlugins = {
  space: '/work', skipped: [], settings: { state: 'loaded', values: new Map(), reason: null },
  plugins: [{
    name: 'acme', major: 1, release: '1.0.0', scope: 'host', description: null, availability: 'available', message: null,
    types: [{ reference: 'acme@1/layers', panelType: 'layers', title: 'Layers', produces: 'table', params: [] }],
  }],
};

let port: MemoryWebPagePort;
let pages: WebPages;
const onReviewApprove = vi.fn();
const onShowInstead = vi.fn();
const onRetry = vi.fn<NonNullable<PluginPageActions['onRetry']>>();
beforeEach(async () => {
  vi.clearAllMocks();
  port = new MemoryWebPagePort();
  pages = new WebPages(port);
  await Promise.resolve();
});
afterEach(() => pages.dispose());

const tile = (summary: PanelSummary, host = HOST, change: Partial<PluginPageActions> = {}) => (
  <WebPage pages={pages} page={PAGE} summary={summary} host={host} onFocusTile={vi.fn()}
    plugin={{ onReviewApprove, plugins: PLUGINS, onShowInstead, onRetry, ...change }} />
);
const say = (event: PageEvent) => act(() => port.say('items', event));
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });
const texts = () => screen.queryAllByRole('status').map(({ textContent }) => textContent);

describe('where pages cannot be shown', () => {
  it('an_unenforced_page_offers_the_other_panel', () => {
    render(tile(panel()));
    say({ type: 'failed', problem: NOT_ENFORCED });
    expect(screen.getByText("This Mac can't keep the page off the internet, so it wasn't opened.")).toBeTruthy();
    expect(screen.getByText('no content rules')).toBeTruthy();
    expect(button('Try again')).toBeTruthy();
    fireEvent.click(button('Show "Layers" instead'));
    expect(onShowInstead.mock.calls).toEqual([['acme@1/layers']]);
  });

  it('without pages the tile says why', () => {
    const view = render(tile(panel({ plugin: { withoutPages: null } })));
    say({ type: 'failed', problem: NO_ENGINE });
    expect(screen.getByText('Web pages are shown on a Mac only.')).toBeTruthy();
    expect(screen.queryByRole('button', { name: /instead/ })).toBeNull();
    view.rerender(tile(panel()));
    expect(button('Show "Layers" instead').disabled).toBe(false);
    // Nothing can be made in a layout that can't be changed, nor of a type the host doesn't list.
    view.rerender(tile(panel(), HOST, { onShowInstead: null }));
    expect(button('Show "Layers" instead').disabled).toBe(true);
    view.rerender(tile(panel(), HOST, { plugins: null }));
    expect(button('Show "layers" instead').disabled).toBe(true);
    // Nor of a plugin that can't be used, or before the space's settings are read.
    const [plugin] = PLUGINS.plugins;
    view.rerender(tile(panel(), HOST, { plugins: { ...PLUGINS, plugins: [{ ...plugin!, availability: 'plugin_unavailable' }] } }));
    expect(button('Show "Layers" instead').disabled).toBe(true);
    view.rerender(tile(panel(), HOST, { plugins: { ...PLUGINS, settings: { state: 'loading', values: new Map(), reason: null } } }));
    expect(button('Show "Layers" instead').disabled).toBe(true);
    // It is only for an app that can't show the page, not for a page that is broken.
    view.rerender(tile(panel()));
    say({ type: 'failed', problem: { type: 'page', text: 'a file is missing' } });
    expect(screen.queryByRole('button', { name: /instead/ })).toBeNull();
  });
});

it('the tile names the plugin and offers Reload', () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  try {
    const { container } = render(tile(panel()));
    say(LOADED);
    const head = container.querySelector('.web-head')!;
    expect(head.textContent).toContain('Work items');
    expect(within(head as HTMLElement).getByText('Plugin acme').title).toBe('acme@1/items');
    expect(button('no internet')).toBeTruthy();
    fireEvent.click(button('Page actions'));
    // It is approved and denied with its panel, not here.
    expect(screen.getAllByRole('menuitem').map(({ textContent }) => textContent)).toEqual(['Reload', 'Stop the page', 'Clear page data…']);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Reload' }));
    expect(port.of('reload')).toHaveLength(1);
    say({ type: 'hangs', hangs: true });
    expect(texts().join()).toContain('Not responding.');
    fireEvent.click(button('Reload'));
    expect(port.of('reload')).toHaveLength(2);
    // The first crash is answered by a reload, the next one asks.
    say({ type: 'crashed' });
    say(LOADED);
    say({ type: 'crashed' });
    expect(screen.getByText('The page stopped working again.')).toBeTruthy();
    fireEvent.click(button('Reload'));
    say(LOADED);
    say({ type: 'hangs', hangs: true });
    fireEvent.click(button('Stop'));
    expect(port.of('drop')).toHaveLength(1);
    expect(screen.getByText('You stopped the page.')).toBeTruthy();
  } finally {
    vi.useRealTimers();
  }
});

describe('its approval', () => {
  it("is its panel's: the tile offers that and no page to open", () => {
    const denied = panel({ ask: 'panel' }, { state: 'untrusted' });
    const view = render(tile(denied));
    say({ type: 'not_allowed' });
    expect(screen.getByText('Needs your approval')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Open page' })).toBeNull();
    fireEvent.click(button('Review and approve'));
    expect(onReviewApprove).toHaveBeenCalledOnce();
    expect(port.of('decide')).toEqual([]);
    view.rerender(tile(panel({ ask: 'panel' }, { state: 'failed', error: { code: 'manifest', message: 'its manifest is broken', line: null, column: null, snippet: null } })));
    expect(screen.getByText('its manifest is broken')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Review and approve' })).toBeNull();
    view.rerender(tile(panel({ ask: 'no_identity' })));
    expect(screen.getByText("This page can't be allowed: its disk can't tell one folder from another.")).toBeTruthy();
    view.rerender(tile(denied, { ...HOST, connected: false }));
    expect(screen.getByText("studio isn't connected. The page opens when it is back.")).toBeTruthy();
  });

  it('that nobody can tell of now keeps an open page, and says so', () => {
    const error = { code: 'plugin', message: 'the lockfile is being read', line: null, column: null, snippet: null };
    const view = render(tile(panel()));
    say(LOADED);
    expect(texts().join()).not.toContain('stays as it was');
    for (const page of [{ version: null }, null]) {
      view.rerender(tile(panel(page, { state: 'validating', error })));
      // The panel list alone doesn't say it: it may be older than what the host said of the page.
      say({ type: 'unsettled', unsettled: false });
      expect(texts().join()).not.toContain('stays as it was');
      say({ type: 'unsettled', unsettled: true });
      expect(texts()).toContain("It can't be told just now whether this page may run, so it stays as it was: the lockfile is being read");
    }
    // The host said it of the page itself, before the panel list does.
    say({ type: 'unsettled', unsettled: false });
    view.rerender(tile(panel()));
    expect(texts().join()).not.toContain('stays as it was');
    say({ type: 'unsettled', unsettled: true });
    expect(texts()).toContain("It can't be told just now whether this page may run, so it stays as it was.");
    say(LOADED);
    expect(texts().join()).toContain('so it stays as it was.');
    say({ type: 'unsettled', unsettled: false });
    expect(texts().join()).not.toContain('stays as it was');
    view.rerender(tile(panel(), { ...HOST, connected: false }));
    expect(texts()).toContain("studio isn't connected, so the page stays as it was.");
    expect(port.of('drop')).toEqual([]);
    // One that isn't open waits, and says what for.
    view.rerender(tile(panel({ version: null }, { state: 'validating', error })));
    say({ type: 'waiting' });
    expect(screen.getByText('the lockfile is being read')).toBeTruthy();
  });
});

describe("its panel's last run", () => {
  const error = { code: 'exec', message: 'gh is not logged in', line: null, column: null, snippet: null };
  const plugin = panel().plugin!;
  const failed = (change: Partial<typeof plugin> = {}, message = error.message) =>
    panel({}, { state: 'failed', error: { ...error, message }, plugin: { ...plugin, failedGeneration: n(4), ...change } });
  const alerts = () => screen.queryAllByRole('alert').map(({ textContent }) => textContent);

  it('failed without any data: the tile says why and offers Retry', async () => {
    onRetry.mockResolvedValue({ outcome: 'admitted' });
    const view = render(tile(failed()));
    say(LOADED);
    expect(alerts()).toEqual(['gh is not logged inRetry']);
    const retry = button('Retry');
    fireEvent.click(retry);
    fireEvent.click(retry);
    // The run that is shown failing, and once.
    expect(onRetry.mock.calls.map(([asked]) => asked)).toEqual([{ revision: '1', targetGeneration: '4' }]);
    expect(texts()).toContain('retrying…');
    // It failed again, for another reason.
    view.rerender(tile(failed({ failedGeneration: n(5) }, 'gh is gone')));
    expect(texts()).not.toContain('retrying…');
    onRetry.mockRejectedValue(new Error('the host is busy'));
    fireEvent.click(button('Retry'));
    await waitFor(() => expect(alerts()).toContain("Couldn't retry: the host is busy"));
    onRetry.mockResolvedValue({ outcome: 'ignored' });
    fireEvent.click(button('Retry'));
    await waitFor(() => expect(texts()).not.toContain('retrying…'));
    view.rerender(tile(failed(), HOST, { onRetry: null }));
    expect(button('Retry').getAttribute('aria-disabled')).toBe('true');
    view.rerender(tile(panel()));
    expect(alerts()).toEqual([]);
    expect(port.of('drop')).toEqual([]);
  });

  it('failed after another: the page keeps its data, and there is nothing to retry', () => {
    const announcement = {
      resultId: n(7), generation: n(3), descriptorHash: 'd', recordType: 'combine/page@1', bytes: 9, records: 1, errors: 0,
      recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'failed' as const, laterPages: [],
    };
    render(tile(failed({ announcement, failedGeneration: undefined })));
    say(LOADED);
    expect(alerts()).toEqual(["Couldn't refresh: gh is not logged in"]);
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  });

  it("couldn't use a source that isn't approved: it is offered for review", () => {
    const onReviewSources = vi.fn();
    const sourceApproval = { name: 'acme', scope: { type: 'host' as const } };
    render(tile(failed({ sourceApproval }), HOST, { onReviewSources }));
    say(LOADED);
    expect(screen.getByText("This plugin has a source you haven't approved on this host.")).toBeTruthy();
    fireEvent.click(button('Review sources'));
    expect(onReviewSources.mock.calls[0]?.[0]).toBe(sourceApproval);
  });
});
