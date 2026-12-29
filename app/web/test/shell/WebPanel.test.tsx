/** A web page's tile and the Web tab (#458): what is said, asked and offered. */
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import type { PageSummary, PanelList, PanelSummary } from '../../src/model/panels';
import type { PageEvent, PageProblem } from '../../src/model/webPage';
import { AGENT_STAYS_MS, WebPages } from '../../src/panels/webPages';
import { CARD_READ_MS, WebPage } from '../../src/shell/WebPage';
import { WebTile } from '../../src/shell/WebTile';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';
import { HOST_A } from '../support/snapshots';

const HOST = { name: 'studio', connected: true };
const PAGE = { hostId: HOST_A, space: '/work', panel: 'board' };
const n = (value: number): DecimalU64 => String(value) as DecimalU64;

const info = (change: Partial<PageSummary> = {}): PageSummary => ({
  version: 'v2', hosts: [], files: n(3), bytes: n(20_480), madeHere: true, ask: null, newHosts: [], changed: [], changedMore: n(0), problem: null, ...change,
});
const panel = (change: Partial<PageSummary> = {}, id = 'board', title = 'Release board'): PanelSummary => ({
  id, title, renderer: 'web', revision: n(1), state: 'validated', error: null, createdBy: { type: 'agent', slot: 'claude' }, lifetime: 'persistent', plugin: null,
  page: info(change),
});

let port: MemoryWebPagePort;
let pages: WebPages;
let urls: MemoryOpenUrlPort;
beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  port = new MemoryWebPagePort();
  urls = new MemoryOpenUrlPort();
  pages = new WebPages(port);
  await Promise.resolve();
});
afterEach(() => {
  pages.dispose();
  vi.useRealTimers();
});
/** The card is looked at for as long as it asks for. */
const read = () => act(() => { vi.advanceTimersByTime(CARD_READ_MS); });

const say = (event: PageEvent, of = 'board') => act(() => port.say(of, event));
const page = (summary: PanelSummary, host = HOST, onFocusTile = vi.fn()) =>
  <WebPage pages={pages} page={PAGE} summary={summary} host={host} onFocusTile={onFocusTile} openUrlPort={urls} />;
const button = (name: string | RegExp) => screen.getByRole('button', { name });
const pick = (name: string) => {
  fireEvent.click(button('Page actions'));
  fireEvent.click(screen.getByRole('menuitem', { name }));
};

describe('the approval card', () => {
  const found = info({ madeHere: false, ask: 'found', hosts: ['*'], newHosts: ['*'] });

  it('says who made the page, that it may reach any site, and allows the version it shows', () => {
    const view = render(page(panel(found)));
    say({ type: 'not_allowed' });
    const card = screen.getByRole('region', { name: 'Open this page?' });
    expect(card.textContent).toContain('This page came with the project. Nobody made it on this host.');
    expect(card.textContent).toContain('It says claude made it. 3 files, 20 KB.');
    expect(within(card).getByText('any site').tagName).toBe('STRONG');
    expect(document.activeElement).toBe(document.body);
    // A press meant for what stood there before allows nothing.
    fireEvent.click(button('Open page'));
    expect(port.of('decide')).toEqual([]);
    expect(card.textContent).not.toContain('This page changed');
    read();
    fireEvent.click(button('Open page'));
    expect(port.last('decide')).toMatchObject({ decision: { type: 'approve', version: 'v2', changes: false } });
    expect(button('Opening…')).toHaveProperty('disabled', true);
    say({ type: 'decided', problem: 'The page has changed since then.' });
    expect(within(screen.getByRole('region')).getByRole('alert').textContent).toBe('The page has changed since then.');
    // Another version asks anew, without the choice made for the last one.
    fireEvent.click(screen.getByRole('checkbox'));
    view.rerender(page(panel({ ...found, version: 'v3' })));
    expect(screen.getByRole<HTMLInputElement>('checkbox').checked).toBe(false);
    read();
    fireEvent.click(screen.getByRole('checkbox'));
    fireEvent.click(button('Open page'));
    expect(port.last('decide')).toMatchObject({ decision: { type: 'approve', version: 'v3', changes: true } });
  });

  it('never allows a version that came under the press, says that it changed, and keeps the focus', () => {
    const view = render(page(panel(found)));
    say({ type: 'not_allowed' });
    read();
    button('Open page').focus();
    for (const version of ['v3', 'v4']) {
      view.rerender(page(panel({ ...found, version, hosts: [`${version}.example`], newHosts: [] })));
      const open = button('Open page');
      expect(document.activeElement).toBe(open);
      expect(open.getAttribute('aria-disabled')).toBe('true');
      expect(within(screen.getByRole('region')).getByRole('status').textContent).toBe('This page changed while this card was open.');
      act(() => { vi.advanceTimersByTime(CARD_READ_MS - 1); });
      fireEvent.click(open);
    }
    expect(port.of('decide')).toEqual([]);
    act(() => { vi.advanceTimersByTime(1); });
    expect(button('Open page').getAttribute('aria-disabled')).toBeNull();
    fireEvent.click(button('Open page'));
    expect(port.of('decide')).toMatchObject([{ decision: { type: 'approve', version: 'v4', changes: false } }]);
  });

  it('asks anew when an earlier version comes back, and when only what is said of one changes', () => {
    const view = render(page(panel(found)));
    say({ type: 'not_allowed' });
    // The version that comes back does so before the other could be read.
    for (const changes of [[{ version: 'v1' }, {}], [{ ask: 'elsewhere' as const }]]) {
      read();
      fireEvent.click(screen.getByRole('checkbox'));
      for (const change of changes) view.rerender(page(panel({ ...found, ...change })));
      expect(screen.getByRole<HTMLInputElement>('checkbox').checked).toBe(false);
      fireEvent.click(button('Open page'));
      expect(port.of('decide')).toEqual([]);
    }
    read();
    fireEvent.click(button('Open page'));
    expect(port.of('decide')).toMatchObject([{ decision: { type: 'approve', version: 'v2', changes: false } }]);
  });

  it('names what changed and the new sites', () => {
    render(page(panel({ ask: 'sites', hosts: ['a.example', 'b.example'], newHosts: ['b.example'], changed: ['app.js'], changedMore: n(4) })));
    say({ type: 'not_allowed' });
    const card = screen.getByRole('region');
    expect(card.textContent).toContain('Changed: app.js and 4 more');
    expect(within(card).getAllByRole('listitem').map((item) => item.textContent)).toEqual(['a.example', 'b.example new']);
  });

  it('offers no approval that would not hold, and none while the host is away', () => {
    const view = render(page(panel({ ask: 'no_identity' })));
    say({ type: 'not_allowed' });
    expect(screen.queryByRole('button', { name: 'Open page' })).toBeNull();
    // A plugin's page has no approval of its own.
    view.rerender(page(panel({ ask: 'panel' })));
    expect(screen.getByText("This page is a plugin's, and its panel isn't approved.")).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Open page' })).toBeNull();
    view.rerender(page(panel(found), { ...HOST, connected: false }));
    expect(screen.getByText("studio isn't connected. The page opens when it is back.")).toBeTruthy();
  });

  it('is not shown for a page made here: it opens by itself', () => {
    render(page(panel()));
    expect(port.of('open')).toHaveLength(1);
    expect(screen.queryByRole('region')).toBeNull();
    say({ type: 'loaded', version: 'v2' });
    expect(port.of('decide')).toEqual([]);
  });
});

describe("a page without WebKit's sandbox", () => {
  it('says so in its line, and a press explains it', () => {
    render(page(panel()));
    say({ type: 'loading', version: 'v2' });
    expect(screen.queryByRole('button', { name: 'without sandbox' })).toBeNull();
    say({ type: 'loaded', version: 'v2', unsandboxed: true });
    const words = "WebKit's extra sandbox isn't available here. The page is held to its sites all the same.";
    expect(screen.queryByText(words)).toBeNull();
    fireEvent.click(button('without sandbox'));
    expect(screen.getByText(words)).toBeTruthy();
    fireEvent.click(button('without sandbox'));
    expect(screen.queryByText(words)).toBeNull();
    say({ type: 'crashed' });
    expect(screen.queryByRole('button', { name: 'without sandbox' })).toBeNull();
  });

  it('is said of no page that has it', () => {
    render(page(panel()));
    say({ type: 'loaded', version: 'v2' });
    expect(screen.queryByRole('button', { name: 'without sandbox' })).toBeNull();
  });
});

describe('an agent that uses the page', () => {
  it('is named beside the page while it does, and for a moment after', () => {
    const view = render(page(panel()));
    say({ type: 'loaded', version: 'v2' });
    expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
    say({ type: 'driven', agent: 'builder' });
    expect(screen.getByText('builder is using this page')).toBeTruthy();
    // The page keeps its place, so that no step misses what it aims at.
    expect(view.container.querySelectorAll('.web-row')).toHaveLength(0);
    say({ type: 'driven', agent: null });
    expect(button('Stop')).toBeTruthy();
    act(() => { vi.advanceTimersByTime(AGENT_STAYS_MS); });
    expect(screen.queryByText('builder is using this page')).toBeNull();
    // Another run in that moment keeps its line.
    say({ type: 'driven', agent: 'builder' });
    say({ type: 'driven', agent: null });
    say({ type: 'driven', agent: 'tester' });
    act(() => { vi.advanceTimersByTime(AGENT_STAYS_MS * 2); });
    expect(screen.getByText('tester is using this page')).toBeTruthy();
  });

  it('is stopped by the button, and goes with the page', () => {
    render(page(panel()));
    say({ type: 'loaded', version: 'v2' });
    say({ type: 'driven', agent: 'builder' });
    fireEvent.click(button('Stop'));
    expect(port.of('stopDrive', 'board')).toHaveLength(1);
    expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
    say({ type: 'driven', agent: 'builder' });
    pick('Stop the page');
    expect(screen.queryByText('builder is using this page')).toBeNull();
  });
});

describe('what stands in the page’s place', () => {
  const failed = (problem: PageProblem): PageEvent => ({ type: 'failed', problem });
  it.each<[string, PageEvent, string, string | null]>([
    ['loading', { type: 'loading', version: 'v2' }, 'Loading the page…', null],
    ['another system', failed({ type: 'not_supported', why: { type: 'platform' } }), 'Web pages are shown on a Mac only.', null],
    ['an older macOS', failed({ type: 'not_supported', why: { type: 'system', needs: 14, has: 13 } }),
      'Web pages need macOS 14 or later. This Mac has macOS 13.', null],
    ['rules that do not hold', failed({ type: 'not_enforced', text: 'no list' }), "This Mac can't hold the page to its sites, so it wasn't opened.", 'Try again'],
    ['a problem in its files', failed({ type: 'page', text: 'index.html is missing' }), "The page couldn't be opened.", 'Try again'],
  ])('%s', (_name, event, text, offer) => {
    render(page(panel()));
    say(event);
    expect(screen.getByText(text)).toBeTruthy();
    if (offer === null) expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull();
    else {
      fireEvent.click(button(offer));
      expect(port.of('reload')).toHaveLength(1);
    }
  });

  it('a crash reloads by itself, a second one waits for the user', () => {
    render(page(panel()));
    say({ type: 'loaded', version: 'v2' });
    say({ type: 'crashed' });
    say({ type: 'loaded', version: 'v2' });
    say({ type: 'crashed' });
    expect(port.of('reload')).toHaveLength(1);
    expect(screen.getByText('The page stopped working again.')).toBeTruthy();
    fireEvent.click(button('Reload'));
    expect(port.of('reload')).toHaveLength(2);
  });

  it('a page that hangs, and a newer version, offer their way on beside it', () => {
    render(page(panel()));
    say({ type: 'loaded', version: 'v2' });
    say({ type: 'hangs', hangs: true });
    expect(screen.getByText('Not responding.')).toBeTruthy();
    fireEvent.click(button('Stop'));
    expect(screen.getByText('You stopped the page.')).toBeTruthy();
    fireEvent.click(button('Load'));
    say({ type: 'loaded', version: 'v2' });
    say({ type: 'newer', version: 'v3' });
    fireEvent.click(button('Reload'));
    expect(port.of('reload')).toHaveLength(1);
    expect(screen.queryByText('New version.')).toBeNull();
  });

  it('a newer version that loads by itself, or is taken back, leaves no note', () => {
    render(page(panel()));
    say({ type: 'loaded', version: 'v2' });
    for (const event of [{ type: 'not_newer' }, { type: 'loading', version: 'v3' }] as const) {
      say({ type: 'newer', version: 'v3' });
      expect(screen.getByText('New version.')).toBeTruthy();
      say(event);
      expect(screen.queryByText('New version.')).toBeNull();
    }
    expect(port.of('reload')).toHaveLength(0);
  });

  it('a page whose files broke stays, and says why it does', () => {
    const { rerender } = render(page(panel()));
    say({ type: 'loaded', version: 'v2' });
    expect(screen.queryByText(/files can't be used/)).toBeNull();
    rerender(page(panel({ problem: 'page/index.html is missing' })));
    expect(screen.getByText("The page's files can't be used, so it stays as it was: page/index.html is missing").closest('[role="status"]')).not.toBeNull();
    expect(port.of('drop')).toHaveLength(0);
    rerender(page(panel()));
    expect(screen.queryByText(/files can't be used/)).toBeNull();
  });
});

it('revokes and clears from its menu, and clears only after a question', () => {
  render(page(panel()));
  say({ type: 'loaded', version: 'v2' });
  pick('Stop allowing this page');
  expect(port.last('decide')).toMatchObject({ decision: { type: 'revoke' } });
  pick('Clear page data…');
  expect(port.of('clear')).toEqual([]);
  fireEvent.click(button('Clear'));
  expect(port.of('clear')).toHaveLength(1);
  say({ type: 'cleared' });
  expect(screen.getByText("The page's data was cleared.")).toBeTruthy();
});

it('moves no focus for a press in a menu, which WebKit would move out of it', () => {
  render(page(panel(), { ...HOST, connected: false }));
  // `false`: the browser does nothing of its own for the press.
  expect(fireEvent.mouseDown(button('Page actions'))).toBe(false);
  fireEvent.click(button('Page actions'));
  const items = screen.getAllByRole('menuitem');
  expect(items).toHaveLength(4);
  for (const item of items) {
    // WebKit tells nobody of a press on a disabled button.
    expect(item).toHaveProperty('disabled', false);
    expect(fireEvent.mouseDown(item)).toBe(false);
  }
  const off = screen.getByRole('menuitem', { name: 'Stop allowing this page' });
  expect(off.getAttribute('aria-disabled')).toBe('true');
  fireEvent.click(off);
  expect(port.of('decide')).toEqual([]);
  expect(screen.getByRole('menu')).toBeTruthy();
  // Pressed again, the button closes the menu and has the focus, as with Escape.
  fireEvent.click(button('Page actions'));
  expect(screen.queryByRole('menu')).toBeNull();
  expect(document.activeElement).toBe(button('Page actions'));
});

it('puts its menu on the side with room, over a tile that is lower than the menu', () => {
  const height = vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(170);
  render(page(panel()));
  const at = (top: number) => {
    button('Page actions').getBoundingClientRect = () => new DOMRect(600, top, 30, 24);
    fireEvent.click(button('Page actions'));
    const { style } = screen.getByRole('menu');
    const placed = [style.top, style.bottom, style.maxHeight];
    fireEvent.click(button('Page actions'));
    return placed;
  };
  expect(window.innerHeight).toBe(768);
  expect(at(100)).toEqual(['124px', 'auto', '636px']);
  expect(at(700)).toEqual(['auto', '68px', '692px']);
  height.mockRestore();
});

it('says why the data may still be there when a clear fails, until it is cleared', async () => {
  render(page(panel()));
  say({ type: 'loaded', version: 'v2' });
  port.clearFails = 'could not write stores.json';
  pick('Clear page data…');
  fireEvent.click(button('Clear'));
  await act(async () => {});
  expect(screen.getByRole('alert').textContent).toBe("The page's data may still be there: could not write stores.json");
  // One that took long is done after all.
  say({ type: 'cleared' });
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getByText("The page's data was cleared.")).toBeTruthy();
  port.clearFails = null;
  pick('Clear page data…');
  fireEvent.click(button('Clear'));
  expect(screen.queryByRole('alert')).toBeNull();
});

it('names the sites of the version that is shown, also while the panel names others', () => {
  const view = render(page(panel()));
  const newer = page(panel({ version: 'v3', hosts: ['new.example'] }));
  say({ type: 'loading', version: 'v2', hosts: [] });
  view.rerender(newer);
  expect(button('no internet')).toBeTruthy();
  say({ type: 'loaded', version: 'v2', hosts: [] });
  say({ type: 'newer', version: 'v3' });
  expect(button('no internet')).toBeTruthy();
  fireEvent.click(button('Reload'));
  say({ type: 'loading', version: 'v3', hosts: ['new.example'] });
  expect(button('new.example')).toBeTruthy();
  say({ type: 'not_allowed' });
  expect(button('new.example')).toBeTruthy();
});

it('opens a pressed link only by its own button, and shows the console in a line', async () => {
  render(page(panel({ hosts: ['a.example', 'b.example'] })));
  say({ type: 'loaded', version: 'v2' });
  expect(button('2 sites')).toBeTruthy();
  say({ type: 'link', address: 'https://docs.example/x' });
  expect(urls.urls).toEqual([]);
  await act(async () => fireEvent.click(button('Open in browser')));
  expect(urls.urls).toEqual(['https://docs.example/x']);
  expect(screen.queryByText('https://docs.example/x')).toBeNull();
  say({ type: 'console', line: { level: 'error', text: '<b>boom</b>', source: null, line: null } });
  expect(screen.getByText('<b>boom</b>')).toBeTruthy();
  fireEvent.click(button('Console: 1, 1 error'));
  expect(within(screen.getByRole('list', { name: "The page's console" })).getAllByRole('listitem')).toHaveLength(1);
});

describe('the Web tab', () => {
  const list = (panels: PanelSummary[], change: Partial<PanelList> = {}): PanelList =>
    ({ space: '/work', panels, closedPanels: [], skipped: [], error: null, ...change });
  const tile = (it: PanelList | null, props: Partial<Parameters<typeof WebTile>[0]> = {}) => (
    <WebTile pages={pages} space={{ hostId: HOST_A, path: '/work' }} list={it} host={HOST} chosen={null}
      onChoose={vi.fn()} onFocusTile={vi.fn()} openUrlPort={urls} {...props} />
  );
  const two = list([panel(), panel({ ask: 'found', madeHere: false }, 'found', 'Old page')]);

  it('lists the space’s pages, marks one that waits, and draws the chosen one', () => {
    const onChoose = vi.fn();
    const view = render(tile(two, { onChoose }));
    expect(screen.getAllByRole('tab').map((tab) => [tab.textContent, tab.getAttribute('aria-selected')]))
      .toEqual([['Release board', 'true'], ['Old page · waits for you', 'false']]);
    fireEvent.click(screen.getAllByRole('tab')[1]!);
    expect(onChoose).toHaveBeenCalledWith('found');
    view.rerender(tile(two, { chosen: 'found' }));
    expect(pages.view(PAGE).tile).toBeNull();
    // One that is gone gives way to the first.
    view.rerender(tile(two, { chosen: 'gone' }));
    expect(screen.getAllByRole('tab')[0]!.getAttribute('aria-selected')).toBe('true');
  });

  it('keeps the page it shows when another comes before it', () => {
    const onChoose = vi.fn();
    const view = render(tile(list([panel()]), { onChoose }));
    expect(onChoose.mock.calls).toEqual([['board']]);
    view.rerender(tile(list([panel({}, 'a-new-one', 'New'), panel()]), { onChoose, chosen: 'board' }));
    expect(screen.getByRole('tab', { selected: true }).textContent).toBe('Release board');
    expect(onChoose).toHaveBeenCalledTimes(1);
  });

  it('goes into the page by Enter on its tab, and comes back to the tab', () => {
    const onFocusTile = vi.fn();
    render(tile(two, { onFocusTile }));
    document.querySelector('.web-hole')!.getBoundingClientRect = () => new DOMRect(0, 0, 300, 200);
    say({ type: 'loaded', version: 'v2' });
    const [tab] = screen.getAllByRole('tab');
    fireEvent.click(tab!, { detail: 1 });
    expect(port.of('focus')).toEqual([]);
    fireEvent.click(tab!, { detail: 0 });
    expect(port.of('focus')).toHaveLength(1);
    say({ type: 'pressed' });
    expect(onFocusTile).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(tab);
    tab!.blur();
    say({ type: 'left' });
    expect(document.activeElement).toBe(tab);
  });

  it('closes and reopens pages, and says when there are none', () => {
    const [onClose, onReopen] = [vi.fn(), vi.fn()];
    const view = render(tile(list([panel()], { closedPanels: [
      { id: 'done', title: 'Done', renderer: 'web' }, { id: 'notes', title: 'Notes', renderer: 'markdown' },
    ] }), { onClose, onReopen }));
    fireEvent.click(button('Close page Release board'), { detail: 1 });
    expect(onClose).toHaveBeenCalledWith('board', 'pointer');
    fireEvent.click(button('Reopen a closed page'));
    expect(screen.getAllByRole('menuitem').map((item) => item.textContent)).toEqual(['Done']);
    fireEvent.click(screen.getByRole('menuitem'));
    expect(onReopen).toHaveBeenCalledWith('done');
    view.rerender(tile(list([])));
    expect(screen.getByText('No web pages in this space. Ask an agent to make one.')).toBeTruthy();
    view.rerender(tile(null));
    expect(screen.getByRole('status').textContent).toBe("Waiting for the host's panel list…");
  });

  it('draws a page once: the other place offers to show it there', () => {
    render(<>{tile(two)}{page(panel())}</>);
    expect(screen.getAllByText('This page is shown in another tile.')).toHaveLength(1);
    fireEvent.click(button('Show here'));
    expect(screen.getAllByText('This page is shown in another tile.')).toHaveLength(1);
    expect(port.of('open')).toHaveLength(1);
  });
});
