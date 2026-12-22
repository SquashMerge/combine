import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { PanelRequestError } from '../../src/model/panels';
import { parseDescriptor } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { LOADED_ROWS_COPY } from '../../src/panels/dataPanelView';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { geometry } from '../support/viewGeometry';
import { PAGED_LIST_KIND, PAGED_TABLE_KIND, PANEL, SPACE, issue, pageContent, pagedAnnouncement, pagedSummary } from '../fixtures/paging';

const HOST = 'host-1' as HostId;

function mount(first = pageContent('10', [issue(1, 'a'), issue(2, 'b'), issue(3, 'c old')], 'c2'), later: string[] = []) {
  const port = new MemoryPanelPort();
  const props = (
    laterPages: string[], resultId = '10', targetGeneration = '1' as DecimalU64, session = 1, connected = true,
  ) => {
    const summary = pagedSummary(resultId, laterPages);
    const announcement = { ...pagedAnnouncement(resultId, laterPages), targetGeneration };
    return {
      hostId: HOST, space: SPACE, panelId: PANEL, focused: false, session, connected, port,
      entry: { kind: 'listed' as const, summary: { ...summary, plugin: { ...summary.plugin!, announcement } } },
    };
  };
  const view = render(<DataPanel {...props(later)} />);
  const announce = (laterPages: string[], resultId = '10', targetGeneration = '1' as DecimalU64) =>
    view.rerender(<DataPanel {...props(laterPages, resultId, targetGeneration)} />);
  /** The host session ends and another begins, under the same mounted panel. */
  const reconnect = (resultId: string) => {
    view.rerender(<DataPanel {...props(later, '10', '1' as DecimalU64, 1, false)} />);
    view.rerender(<DataPanel {...props(later, resultId, '1' as DecimalU64, 2)} />);
  };
  const draw = async () => {
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    await act(async () => port.resultSends[0]!.resolve(first));
    await act(async () => port.kindSends[0]!.resolve(PAGED_LIST_KIND('append')));
    await waitFor(() => expect(screen.getByText('a')).toBeTruthy());
  };
  return { port, announce, reconnect, draw, ...view };
}

const items = () => screen.getAllByRole('listitem').map((node) => node.textContent);
const status = () => screen.getAllByRole('status').map((node) => node.textContent);

describe('DataPanel paging', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it('shows Load more and the first-N note for a first page with an offer', async () => {
    const panel = mount();
    await panel.draw();
    expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy();
    expect(status()).toContain('Showing the first 3 records.');
    expect(status()).not.toContain(LOADED_ROWS_COPY);
  });

  it('asks for the offered cursor and says Loading while it waits, keeping focus', async () => {
    const panel = mount();
    await panel.draw();
    const button = screen.getByRole('button', { name: 'Load more' });
    button.focus();
    fireEvent.click(button);
    expect(panel.port.pageRequests).toMatchObject([{ hostId: HOST, space: SPACE, panel: PANEL, cursor: 'c2' }]);
    const loading = screen.getByRole('button', { name: 'Loading…' });
    expect(loading).toBe(button);
    expect(document.activeElement).toBe(button);
    expect(loading.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(loading);
    expect(panel.port.pageRequests).toHaveLength(1);
  });

  it('draws a published page once it is announced and pulled, and ends at the last page', async () => {
    const panel = mount();
    await panel.draw();
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));
    expect(screen.getByRole('button', { name: 'Loading…' })).toBeTruthy();
    act(() => panel.announce(['11']));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    expect(panel.port.resultSends[1]).toMatchObject({ resultId: '11', panel: PANEL });
    await act(async () => panel.port.resultSends[1]!.resolve(pageContent('11', [issue(4, 'd')], null)));
    expect(items()).toEqual(['a', 'b', 'c old', 'd']);
    expect(screen.queryByRole('button')).toBeNull();
    expect(status()).not.toContain('Showing the first 4 records.');
  });

  it('does not await an old publication after the same cached base is re-offered to a new target', async () => {
    const panel = mount();
    await panel.draw();
    const button = screen.getByRole('button', { name: 'Load more' });
    button.focus();
    fireEvent.click(button);
    act(() => panel.announce([], '10', '2' as DecimalU64));
    expect(panel.port.resultSends).toHaveLength(1);
    expect(button.getAttribute('aria-busy')).toBe('true');
    expect(document.activeElement).toBe(button);
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));

    expect(button.textContent).toBe('Load more');
    expect(button.hasAttribute('aria-busy')).toBe(false);
    expect(button.hasAttribute('aria-disabled')).toBe(false);
    expect(document.activeElement).toBe(button);
    fireEvent.click(button);
    expect(panel.port.pageRequests.map(({ cursor }) => cursor)).toEqual(['c2', 'c2']);
    await act(async () => panel.port.pageRequests[1]!.resolve({ outcome: 'published', resultId: '12' as DecimalU64 }));
    expect(button.textContent).toBe('Loading…');
    act(() => panel.announce(['12'], '10', '2' as DecimalU64));
    expect(panel.port.resultSends.map(({ resultId }) => resultId)).toEqual(['10', '12']);
    await act(async () => panel.port.resultSends[1]!.resolve(pageContent('12', [issue(4, 'new target page')], null)));
    expect(items()).toEqual(['a', 'b', 'c old', 'new target page']);
  });

  it('shows a record that shifted between pages once, at its first position, with the later value', async () => {
    const panel = mount();
    await panel.draw();
    act(() => panel.announce(['11']));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    await act(async () => panel.port.resultSends[1]!.resolve(pageContent('11', [issue(3, 'c new'), issue(4, 'd')], 'c3')));
    expect(items()).toEqual(['a', 'b', 'c new', 'd']);
    expect(status()).toContain('Showing the first 4 records.');
  });

  it('follows later pages announced to a client that never asked, such as after a restart', async () => {
    const panel = mount(undefined, ['11', '12']);
    await panel.draw();
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    await act(async () => panel.port.resultSends[1]!.resolve(pageContent('11', [issue(4, 'd')], 'c3')));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(3));
    await act(async () => panel.port.resultSends[2]!.resolve(pageContent('12', [issue(5, 'e')], null)));
    expect(items()).toEqual(['a', 'b', 'c old', 'd', 'e']);
  });

  it('swaps moved and removed rows in once', async () => {
    const panel = mount(undefined, ['11']);
    await panel.draw();
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    await act(async () => panel.port.resultSends[1]!.resolve(pageContent('11', [issue(4, 'd')], null)));
    const drawn = () => screen.queryAllByRole('listitem').map((node) => node.textContent).join();
    expect(drawn()).toBe('a,b,c old,d');
    const seen = new Set<string>();
    const observer = new MutationObserver(() => { seen.add(drawn()); });
    observer.observe(panel.container, { subtree: true, childList: true, attributes: true, characterData: true });

    act(() => panel.announce(['21'], '20'));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(3));
    await act(async () => panel.port.resultSends[2]!.resolve(pageContent('20', [issue(4, 'd'), issue(1, 'a')], 'c2')));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(4));
    expect(drawn()).toBe('a,b,c old,d');
    expect(screen.getByText('loading newer…', { exact: false })).toBeTruthy();
    await act(async () => panel.port.resultSends[3]!.resolve(pageContent('21', [issue(3, 'c new')], null)));
    await act(async () => {});
    observer.disconnect();

    expect(drawn()).toBe('d,a,c new');
    expect([...seen].filter((rows) => rows !== 'a,b,c old,d')).toEqual(['d,a,c new']);
  });

  it.each(['before', 'after'])('takes a page listed in place of a gone one, listed %s the failure', async (order) => {
    const panel = mount(undefined, ['11']);
    await panel.draw();
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    await act(async () => panel.port.resultSends[1]!.resolve(pageContent('11', [issue(4, 'd')], null)));
    const pull = async (resultId: string, content: ReturnType<typeof pageContent>) => {
      await waitFor(() => expect(panel.port.resultSends.at(-1)?.resultId).toBe(resultId));
      await act(async () => panel.port.resultSends.at(-1)!.resolve(content));
    };
    const first = pageContent('20', [issue(1, 'a2')], 'c2');

    act(() => panel.announce(['21'], '20'));
    await pull('20', first);
    await waitFor(() => expect(panel.port.resultSends.at(-1)?.resultId).toBe('21'));
    const gone = panel.port.resultSends.at(-1)!;
    if (order === 'before') act(() => panel.announce(['22'], '20'));
    await act(async () => gone.reject(new PanelRequestError('result_gone', 'gone')));
    if (order === 'after') {
      act(() => panel.announce(['22'], '20'));
      await pull('20', first);
    }
    await pull('22', pageContent('22', [issue(5, 'e')], null));

    expect(items()).toEqual(['a2', 'e']);
    expect(panel.container.textContent).not.toContain("Couldn't load more");
  });

  it('starts without a reading position after a reconnect', async () => {
    geometry();
    const rows = [issue(1, 'a'), ...Array.from({ length: 60 }, (_, i) => issue(i + 2))];
    const panel = mount(pageContent('10', rows, 'c2'));
    await panel.draw();
    const list = () => screen.getByTestId('view-list');
    list().scrollTop = 30 * 28;
    fireEvent.scroll(list());
    const before = list();

    panel.reconnect('20');
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    await act(async () => panel.port.resultSends[1]!.resolve(pageContent('20', rows, 'c2')));
    await act(async () => panel.port.kindSends[1]!.resolve(PAGED_LIST_KIND('append')));
    await waitFor(() => expect(list()).not.toBe(before));

    expect(list().scrollTop).toBe(0);
  });

  it('stops at a page the daemon no longer holds and says so, with no Load more', async () => {
    const panel = mount(undefined, ['11', '12']);
    await panel.draw();
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    await act(async () => panel.port.resultSends[1]!.reject(new PanelRequestError('result_gone', 'gone')));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(3));
    await act(async () => panel.port.resultSends[2]!.resolve(pageContent('12', [issue(9, 'z')], null)));
    expect(items()).toEqual(['a', 'b', 'c old']);
    expect(screen.queryByRole('button')).toBeNull();
    expect(status()).toContain('Some loaded pages are no longer kept; refresh to load them again.');
  });

  it('says a failed page request as an alert and offers Load more again', async () => {
    const panel = mount();
    await panel.draw();
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'failed', code: 'loader_failed', message: 'exit 1' }));
    expect(screen.getByRole('alert').textContent).toBe("Couldn't load more: exit 1");
    expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy();
  });

  it('says a refused request as a status', async () => {
    const panel = mount();
    await panel.draw();
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'refused', code: 'busy', message: 'wait' }));
    expect(screen.queryByRole('alert')).toBeNull();
    expect(status()).toContain("Couldn't load more: wait");
  });

  it('says a failed call as an alert', async () => {
    const panel = mount();
    await panel.draw();
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => panel.port.pageRequests[0]!.reject(new PanelRequestError(null, 'No reply from the host within 120 s.')));
    expect(screen.getByRole('alert').textContent).toBe("Couldn't load more: No reply from the host within 120 s.");
  });

  it('freezes the drawn records without Load more while a newer first page loads', async () => {
    const panel = mount();
    await panel.draw();
    act(() => panel.announce([], '20'));
    expect(items()).toEqual(['a', 'b', 'c old']);
    expect(screen.queryByRole('button')).toBeNull();
    expect(panel.container.querySelector('[data-view-state]')?.getAttribute('data-view-state')).toBe('current');
  });
  const viewState = (panel: { container: HTMLElement }) => panel.container.querySelector('[data-view-state]')?.getAttribute('data-view-state');

  it('keeps the header Current while a later page is loading', async () => {
    const panel = mount();
    await panel.draw();
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    expect(screen.getByRole('button', { name: 'Loading…' })).toBeTruthy();
    expect(viewState(panel)).toBe('current');
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));
    act(() => panel.announce(['11']));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    expect(viewState(panel)).toBe('current');
  });

  it('offers Load more on an empty first page with a next cursor, and draws the page it loads', async () => {
    const panel = mount(pageContent('10', [], 'c2'));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(1));
    await act(async () => panel.port.resultSends[0]!.resolve(pageContent('10', [], 'c2')));
    await act(async () => panel.port.kindSends[0]!.resolve(PAGED_LIST_KIND('append')));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy());
    expect(status()).toContain('Showing the first 0 records.');
    expect(viewState(panel)).toBe('current');
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    expect(panel.port.pageRequests).toMatchObject([{ cursor: 'c2' }]);
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));
    act(() => panel.announce(['11']));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
    await act(async () => panel.port.resultSends[1]!.resolve(pageContent('11', [issue(1, 'a'), issue(2, 'b')], null)));
    expect(items()).toEqual(['a', 'b']);
    expect(screen.queryByRole('button')).toBeNull();
    expect(viewState(panel)).toBe('current');
  });

  it('says the loaded-rows copy for an empty first page of a table with a next cursor', async () => {
    vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
    const panel = mount(pageContent('10', [], 'c2'));
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(1));
    await act(async () => panel.port.resultSends[0]!.resolve(pageContent('10', [], 'c2')));
    await act(async () => panel.port.kindSends[0]!.resolve(PAGED_TABLE_KIND('append')));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy());
    expect(status()).toContain('Showing the first 0 records.');
    expect(status()).toContain(LOADED_ROWS_COPY);
  });

  it('draws the first page with the default renderer and the notes only for a paged kind whose view is empty', async () => {
    vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(600);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(140);
    const first = pageContent('10', [{ ref: { id: '1' }, title: 'only issue', state: 'Open' }], 'c2');
    const descriptor = parseDescriptor({ record_type: 'combine/issue@1' });
    if (descriptor === null) throw new Error('bad descriptor');
    const panel = mount({ ...first, descriptor });
    await waitFor(() => expect(panel.port.resultSends).toHaveLength(1));
    await act(async () => panel.port.resultSends[0]!.resolve({ ...first, descriptor }));
    await act(async () => panel.port.kindSends[0]!.resolve({
      record: 'combine/issue@1', paging: { mode: 'append', key: '/ref/id' }, view: {},
    }));
    expect(await screen.findByText('only issue')).toBeTruthy();
    // The default renderer draws a table, so its notes fold into the count on the toolbar line.
    expect(status()).not.toContain('Showing the first 1 records.');
    const loaded = document.querySelector('.records-toolbar .records-count + .records-status .data-panel-loaded');
    expect(loaded?.textContent).toBe('· first 1 loaded');
    expect(loaded?.getAttribute('title')).toBe(LOADED_ROWS_COPY);
    expect(screen.queryByRole('button', { name: 'Load more' })).toBeNull();
    expect(viewState(panel)).toBe('current');
  });
});
