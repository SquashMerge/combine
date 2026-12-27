import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelContent, PanelEntry, PanelResultContent, ResultAnnouncement } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { ViewPanel } from '../../src/panels/ViewPanel';
import { MemoryPanelPort } from '../support/memoryPanelPort';

// The built-in kinds the github plugin's Issues and Issue detail panels fill, as the daemon ships them.
const builtInKind = (name: string): JsonObject => JSON.parse(readFileSync(
  resolve(import.meta.dirname, `../../../../crates/combined/src/core/kinds/${name}.json`), 'utf8',
)) as JsonObject;

const NOW = Date.parse('2026-12-16T12:00:00Z');
const HOST = 'host-1' as HostId;
const LIST_HASH = 'a1'.repeat(32);
const DETAIL_HASH = 'd1'.repeat(32);

interface Panel {
  kind: 'combine/issue-list' | 'combine/issue-detail';
  hash: string;
  reference: string;
  recordType: string;
}

const ISSUES: Panel = {
  kind: 'combine/issue-list', hash: LIST_HASH, reference: 'github@2/issues', recordType: 'combine/issue@1',
};
const DETAIL: Panel = {
  kind: 'combine/issue-detail', hash: DETAIL_HASH, reference: 'github@2/issue-detail', recordType: 'combine/issue_detail@1',
};

function announcement(panel: Panel, resultId: string): ResultAnnouncement {
  return {
    resultId: resultId as DecimalU64,
    generation: '1' as DecimalU64,
    descriptorHash: 'h',
    recordType: panel.recordType,
    bytes: 100,
    records: 1,
    errors: 0,
    recordsCapped: false,
    asOfMs: NOW - 5_000,
    finishedMs: NOW - 5_000,
    mark: 'current',
  };
}

/** The panel's list entry as an automatic refresh announces each new result. */
function entry(panel: Panel, resultId: string): PanelEntry {
  return {
    kind: 'listed',
    summary: {
      id: 'p',
      title: null,
      renderer: 'records',
      revision: '1' as DecimalU64,
      state: 'validated',
      error: null,
      createdBy: null,
      lifetime: 'persistent',
      plugin: {
        reference: panel.reference,
        kind: { id: panel.kind, hash: panel.hash },
        refresh: { policy: 'interval', intervalSecs: 60 },
        manifestHash: 'm',
        announcement: announcement(panel, resultId),
      },
    },
  };
}

function content(panel: Panel, resultId: string, records: JsonObject[]): PanelResultContent {
  const descriptor = parseDescriptor({ record_type: panel.recordType });
  const result = parseResult({ records, page: { next_cursor: null, truncated: false } });
  if (descriptor === null || result === null) throw new Error('bad fixture');
  return {
    space: '/work', panel: 'p', resultId: resultId as DecimalU64, descriptorHash: 'h', kindHash: panel.hash,
    descriptor, result, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
}

function issue(id: number, title: string): JsonObject {
  return {
    ref: { backend: 'github', site: 'github.com', scope: 'acme/widget', id: String(id) },
    title,
    state: 'Open',
    native_state: 'open',
    url: `https://github.com/acme/widget/issues/${id}`,
    assignees: ['ada'],
    labels: ['editor'],
    updated_at: '2026-12-16T11:00:00Z',
  };
}

function detail(title: string, body: string): JsonObject {
  return { issue: issue(17, title), body_markdown: body, comments: [] };
}

/** Mounts the panel and draws its first result with the built-in kind's definition. */
async function drawn(panel: Panel, first: JsonObject[]) {
  const port = new MemoryPanelPort();
  const props = (resultId: string, filling = panel): DataPanelProps => ({
    hostId: HOST, space: '/work', panelId: 'p', focused: false, session: 1, connected: true,
    now: () => NOW, port, entry: entry(filling, resultId),
  });
  const view = render(<DataPanel {...props('5')} />);
  await waitFor(() => expect(port.resultSends).toHaveLength(1));
  await act(async () => port.resultSends[0]!.resolve(content(panel, '5', first)));
  await waitFor(() => expect(port.kindSends).toHaveLength(1));
  await act(async () => port.kindSends[0]!.resolve(
    builtInKind(panel.kind === 'combine/issue-list' ? 'issue-list' : 'issue-detail'),
  ));
  await waitFor(() => expect(screen.getByTestId('kind-result-view').dataset.viewPhase).toBe('drawn'));
  const section = view.container.querySelector('section.data-panel') as HTMLElement;
  /** The daemon announces the interval run's newer result; the panel pulls it. */
  const announce = async (resultId: string, filling = panel) => {
    const sends = port.resultSends.length;
    view.rerender(<DataPanel {...props(resultId, filling)} />);
    await waitFor(() => expect(port.resultSends).toHaveLength(sends + 1));
  };
  const deliver = (resultId: string, records: JsonObject[], filling = panel) =>
    act(async () => port.resultSends.at(-1)!.resolve(content(filling, resultId, records)));
  /** The panel's list now says it is gone. */
  const remove = () => view.rerender(<DataPanel {...props('5')} entry={{ kind: 'missing' }} />);
  /** The panel's list now lists this body under the same panel ID. */
  const show = (next: PanelEntry) => view.rerender(<DataPanel {...props('5')} entry={next} />);
  return { port, section, announce, deliver, remove, show, unmount: () => view.unmount() };
}

/** The same panel ID with a static body: `records` drawn from the panel itself, or Markdown. */
function staticEntry(renderer: 'records' | 'markdown'): PanelEntry {
  return {
    kind: 'listed',
    summary: {
      id: 'p', title: null, renderer, revision: '9' as DecimalU64, state: 'validated', error: null,
      createdBy: { type: 'agent', slot: null }, lifetime: 'scratch', plugin: null,
    },
  };
}

function staticContent(renderer: 'records' | 'markdown'): PanelContent {
  const base = {
    space: '/work', id: 'p', revision: '9' as DecimalU64, renderer, state: 'validated' as const, error: null,
  };
  if (renderer === 'markdown') return { ...base, source: 'Static **notes**', descriptor: null, result: null };
  const descriptor = parseDescriptor({ record_type: 'combine/row@1', columns: [{ id: 'name', label: 'Name', type: 'text' }] });
  const result = parseResult({ records: [{ key: 'k1', cells: { name: 'static row' } }] });
  if (descriptor === null || result === null) throw new Error('bad fixture');
  return { ...base, source: '', descriptor, result };
}

const grid = () => within(screen.getByRole('grid'));
const headerNames = () => grid().getAllByRole('columnheader').map((h) => h.firstElementChild?.textContent);
const columnHeader = (name: string) => grid().getByRole('columnheader', { name: new RegExp(`^${name}\\b`) });
const template = () => (document.querySelector('.records-table') as HTMLElement).style.getPropertyValue('--records-template');
const titles = () => {
  const headers = grid().getAllByRole('columnheader');
  const column = headers.indexOf(columnHeader('Title'));
  return grid().getAllByRole('row').slice(1).map((row) => within(row).getAllByRole('gridcell')[column]?.textContent);
};

beforeEach(() => {
  // A tile big enough for the native table to draw every row.
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(800);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(400);
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
  forgetPanelView(HOST, '/work', 'p');
});

describe('a kind View table refreshing on its interval', () => {
  it('keeps_its_sort_hidden_columns_and_widths_across_an_automatic_refresh_of_the_same_panel', async () => {
    const panel = await drawn(ISSUES, [issue(3, 'Charlie'), issue(1, 'Alpha'), issue(2, 'Bravo')]);
    expect(titles()).toEqual(['Charlie', 'Alpha', 'Bravo']);

    // The owner's layout: sort by Title, widen ID, hide Labels.
    fireEvent.click(columnHeader('Title'));
    expect(columnHeader('Title').getAttribute('aria-sort')).toBe('ascending');
    fireEvent.keyDown(grid().getByRole('separator', { name: 'Resize ID' }), { key: 'ArrowRight', shiftKey: true });
    fireEvent.click(screen.getByRole('button', { name: 'Columns' }));
    fireEvent.click(within(screen.getByRole('dialog', { name: 'Columns' })).getByRole('checkbox', { name: 'Labels' }));
    fireEvent.keyDown(screen.getByRole('dialog', { name: 'Columns' }), { key: 'Escape' });
    const layout = { headers: headerNames(), template: template() };
    expect(layout.headers.some((name) => name?.startsWith('Labels'))).toBe(false);
    expect(titles()).toEqual(['Alpha', 'Bravo', 'Charlie']);

    // The interval run publishes a newer result for the same panel, with the same kind.
    await panel.announce('6');
    await panel.deliver('6', [issue(4, 'Delta'), issue(3, 'Charlie'), issue(1, 'Alpha'), issue(2, 'Bravo')]);
    await waitFor(() => expect(grid().getAllByRole('row')).toHaveLength(5));
    expect(panel.port.kindSends).toHaveLength(1);

    // Each is checked on its own, so a failure names every piece of the layout the refresh lost.
    expect.soft(columnHeader('Title').getAttribute('aria-sort')).toBe('ascending');
    expect.soft(titles()).toEqual(['Alpha', 'Bravo', 'Charlie', 'Delta']);
    expect.soft(headerNames()).toEqual(layout.headers);
    expect.soft(template()).toBe(layout.template);
    // Each draw of a kind View draws its table anew, from the layout the panel keeps for it
    // (Refresh in place): one table, with no second one left behind.
    expect.soft(document.querySelectorAll('.records-table')).toHaveLength(1);
  });
});

describe('a kind View refreshing on its interval', () => {
  it('never_greys_the_issue_detail_draw_while_the_newer_result_is_pulled_and_drawn', async () => {
    const panel = await drawn(DETAIL, [detail('Save draft', 'Issue **body**')]);
    const view = screen.getByTestId('kind-result-view');
    expect(view.hasAttribute('data-greyed')).toBe(false);

    // Every moment the drawn content is greyed, as #283's refresh in place forbids for a table.
    const greyed: string[] = [];
    const look = () => {
      for (const node of panel.section.querySelectorAll('[data-testid="kind-result-view"]:not([hidden])')) {
        if (node.hasAttribute('data-greyed')) {
          greyed.push(`greyed; header note: ${panel.section.querySelector('.data-panel-pending')?.textContent ?? ''}`);
        }
      }
    };
    const observer = new MutationObserver(look);
    observer.observe(panel.section, { subtree: true, childList: true, attributes: true });

    await panel.announce('6');
    look();
    expect(screen.getByText('Save draft')).toBeTruthy();
    await panel.deliver('6', [detail('Save draft', 'Issue **body**, edited')]);
    await waitFor(() => expect(screen.getByText('body', { selector: 'strong' }).parentElement?.textContent).toContain('edited'));
    observer.disconnect();
    look();

    expect(greyed).toEqual([]);
  });
});

describe('the layout a kind View table keeps for its panel', () => {
  const rows = () => [issue(3, 'Charlie'), issue(1, 'Alpha'), issue(2, 'Bravo')];
  const freeText = () => screen.getByRole('searchbox', { name: 'Filter rows' }) as HTMLInputElement;
  /** The owner's layout: sorted by Title, filtered to titles with an `r`, Labels hidden. */
  const arrange = () => {
    fireEvent.click(columnHeader('Title'));
    fireEvent.input(freeText(), { target: { value: 'r' } });
    fireEvent.click(screen.getByRole('button', { name: 'Columns' }));
    fireEvent.click(within(screen.getByRole('dialog', { name: 'Columns' })).getByRole('checkbox', { name: 'Labels' }));
    fireEvent.keyDown(screen.getByRole('dialog', { name: 'Columns' }), { key: 'Escape' });
  };
  const arranged = (shown = ['Bravo', 'Charlie']) => {
    expect(columnHeader('Title').getAttribute('aria-sort')).toBe('ascending');
    expect(freeText().value).toBe('r');
    expect(titles()).toEqual(shown);
    expect(headerNames().some((name) => name?.startsWith('Labels'))).toBe(false);
  };
  const fresh = () => {
    expect(columnHeader('Title').getAttribute('aria-sort')).toBe('none');
    expect(freeText().value).toBe('');
    expect(titles()).toEqual(['Charlie', 'Alpha', 'Bravo']);
    expect(headerNames().some((name) => name?.startsWith('Labels'))).toBe(true);
  };

  it('keeps_its_free_text_box_across_a_refresh_and_outlives_the_tile_so_a_space_switch_shows_it_again', async () => {
    const first = await drawn(ISSUES, rows());
    arrange();
    arranged();
    await first.announce('6');
    await first.deliver('6', [issue(9, 'Sierra'), ...rows()]);
    await waitFor(() => expect(titles()).toContain('Sierra'));
    arranged(['Bravo', 'Charlie', 'Sierra']);

    // Switching spaces unmounts the panel's tile; showing the space again draws it anew.
    first.unmount();
    document.body.replaceChildren();
    await drawn(ISSUES, rows());
    arranged();
  });

  it('is_dropped_when_the_panel_is_drawn_with_another_kind', async () => {
    const first = await drawn(ISSUES, rows());
    arrange();
    first.unmount();
    document.body.replaceChildren();
    await drawn({ ...ISSUES, hash: 'b2'.repeat(32) }, rows());
    fresh();
  });

  it('is_dropped_when_a_draw_of_another_kind_through_the_default_renderer_is_committed', async () => {
    const panel = await drawn(ISSUES, rows());
    arrange();
    // Kind B has an empty View: its result draws with the default records renderer.
    const other = { ...ISSUES, hash: 'b2'.repeat(32) };
    await panel.announce('6', other);
    await panel.deliver('6', rows(), other);
    await waitFor(() => expect(panel.port.kindSends).toHaveLength(2));
    await act(async () => panel.port.kindSends[1]!.resolve({ record: 'combine/issue@1', view: {} }));
    await waitFor(() => expect(screen.queryByTestId('kind-result-view')).toBeNull());
    expect(screen.getByRole('grid')).toBeTruthy();

    // Back to kind A: its View table starts fresh, not from the layout of before B.
    await panel.announce('7');
    await panel.deliver('7', rows());
    if (panel.port.kindSends.length === 3) {
      await act(async () => panel.port.kindSends[2]!.resolve(builtInKind('issue-list')));
    }
    await waitFor(() => expect(screen.getByTestId('kind-result-view').dataset.viewPhase).toBe('drawn'));
    await waitFor(() => expect(screen.getAllByRole('grid')).toHaveLength(1));
    fresh();
  });

  it('is_dropped_when_the_panel_body_turns_static_records_and_its_revision_is_drawn', async () => {
    const panel = await drawn(ISSUES, rows());
    arrange();
    panel.show(staticEntry('records'));
    await waitFor(() => expect(panel.port.sends).toHaveLength(1));
    await act(async () => panel.port.sends[0]!.resolve(staticContent('records')));
    await waitFor(() => expect(screen.getByText('static row')).toBeTruthy());
    expect(screen.queryByTestId('kind-result-view')).toBeNull();

    // Back to the plugin body and kind A: its View table starts fresh.
    await panel.announce('7');
    await panel.deliver('7', rows());
    if (panel.port.kindSends.length === 2) {
      await act(async () => panel.port.kindSends[1]!.resolve(builtInKind('issue-list')));
    }
    await waitFor(() => expect(screen.getByTestId('kind-result-view').dataset.viewPhase).toBe('drawn'));
    await waitFor(() => expect(screen.getAllByRole('grid')).toHaveLength(1));
    fresh();
  });

  it('is_dropped_when_the_panel_body_turns_markdown_and_its_revision_is_drawn', async () => {
    const panel = await drawn(ISSUES, rows());
    arrange();
    // A Markdown body is drawn by a view panel in the same tile.
    panel.unmount();
    document.body.replaceChildren();
    const port = new MemoryPanelPort();
    const fragment = () => {
      const drawnText = document.createDocumentFragment();
      drawnText.append('Static notes');
      return drawnText;
    };
    const notes = render(
      <ViewPanel
        hostId={HOST} space="/work" panelId="p" focused={false} entry={staticEntry('markdown')} session={1}
        connected port={port} listenForShortcut={() => () => {}} render={async () => ({ ok: true, fragment: fragment() })}
      />,
    );
    await waitFor(() => expect(port.sends).toHaveLength(1));
    await act(async () => port.sends[0]!.resolve(staticContent('markdown')));
    await waitFor(() => expect(screen.getByText('Static notes')).toBeTruthy());
    notes.unmount();
    document.body.replaceChildren();

    await drawn(ISSUES, rows());
    fresh();
  });

  it('is_kept_while_a_static_body_is_only_being_fetched', async () => {
    const panel = await drawn(ISSUES, rows());
    arrange();
    panel.show(staticEntry('records'));
    await waitFor(() => expect(panel.port.sends).toHaveLength(1));
    // The static revision never arrives: nothing else was committed, so the layout stays.
    panel.unmount();
    document.body.replaceChildren();
    await drawn(ISSUES, rows());
    arranged();
  });

  it('is_dropped_when_the_panel_is_removed', async () => {
    const first = await drawn(ISSUES, rows());
    arrange();
    first.remove();
    first.unmount();
    document.body.replaceChildren();
    await drawn(ISSUES, rows());
    fresh();
  });

});

describe('the scroll position a kind View table keeps for its panel', () => {
  const scroller = () => document.querySelector('.records-scroller') as HTMLElement;
  /** jsdom lays nothing out: every element says it holds this much content. */
  const contentHeight = (px: number) => vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(px);
  const many = (n: number) => Array.from({ length: n }, (_, i) => issue(i + 1, `Issue ${String(i + 1).padStart(3, '0')}`));

  it('keeps_the_scroll_position_across_an_automatic_refresh_of_the_same_panel', async () => {
    contentHeight(60 * 28);
    const panel = await drawn(ISSUES, many(60));
    const first = scroller();
    first.scrollTop = 336;
    fireEvent.scroll(first);

    await panel.announce('6');
    await panel.deliver('6', [...many(60), issue(99, 'Issue 099b')]);
    await waitFor(() => expect(document.querySelector('.records-count')?.textContent).toBe('61 rows'));
    expect(scroller()).not.toBe(first);
    expect(scroller().scrollTop).toBe(336);
    // The rows drawn are the ones at that scroll position, not the top of the list (the active
    // first row is always kept drawn, for the focus).
    expect(document.querySelector('[data-position="30"]')).not.toBeNull();
    expect(document.querySelector('[data-position="1"]')).toBeNull();
  });

  it('clamps_a_kept_scroll_position_to_a_shorter_newer_draw', async () => {
    const height = contentHeight(60 * 28);
    const panel = await drawn(ISSUES, many(60));
    scroller().scrollTop = 1_200;
    fireEvent.scroll(scroller());

    // The newer draw holds 20 rows: 560 px of content in a 400 px scroller.
    height.mockReturnValue(20 * 28);
    await panel.announce('6');
    await panel.deliver('6', many(20));
    await waitFor(() => expect(grid().getAllByRole('row')).toHaveLength(21));
    expect(scroller().scrollTop).toBe(20 * 28 - 400);
  });
});

describe('the scroll position a kind View table keeps, clamped', () => {
  const scroller = () => document.querySelector('.records-scroller') as HTMLElement;
  const many = (n: number) => Array.from({ length: n }, (_, i) => issue(i + 1, `Issue ${String(i + 1).padStart(3, '0')}`));

  it('keeps_the_clamped_position_so_a_longer_draw_after_a_short_one_stays_at_the_top', async () => {
    const height = vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(60 * 28);
    const panel = await drawn(ISSUES, many(60));
    scroller().scrollTop = 336;
    fireEvent.scroll(scroller());

    // Four rows can't scroll: the list shows its top, and that is what is kept.
    height.mockReturnValue(4 * 28);
    await panel.announce('6');
    await panel.deliver('6', many(4));
    await waitFor(() => expect(document.querySelector('.records-count')?.textContent).toBe('4 rows'));
    expect(scroller().scrollTop).toBe(0);

    height.mockReturnValue(60 * 28);
    await panel.announce('7');
    await panel.deliver('7', many(60));
    await waitFor(() => expect(document.querySelector('.records-count')?.textContent).toBe('60 rows'));
    expect(scroller().scrollTop).toBe(0);
  });
});

describe('where a kind View says its status', () => {
  it('the_issue_list_says_it_on_its_table_toolbar_through_every_refresh_with_nothing_above_the_table', async () => {
    const panel = await drawn(ISSUES, [issue(1, 'Alpha'), issue(2, 'Bravo')]);
    const tally = () => panel.section.querySelector('.records-toolbar > .records-tally');
    expect(panel.section.querySelector('.data-panel-header')).toBeNull();
    expect(tally()?.querySelector('.records-count + .records-status .data-panel-word')?.textContent).toBe('Current');

    // Each draw of the View draws a new table: the status moves with it, and no line above the
    // table comes or goes on the way.
    const above: string[] = [];
    const observer = new MutationObserver((records) => {
      for (const record of records) {
        for (const node of [...record.addedNodes, ...record.removedNodes]) {
          if (node instanceof Element && node.tagName.toLowerCase() === 'p') above.push(node.className);
        }
      }
    });
    observer.observe(panel.section, { childList: true });
    await panel.announce('6');
    expect(tally()?.querySelector('.data-panel-pending')?.textContent).toBe('· loading newer…');
    await panel.deliver('6', [issue(1, 'Alpha'), issue(2, 'Bravo'), issue(3, 'Charlie')]);
    await waitFor(() => expect(grid().getAllByRole('row')).toHaveLength(4));
    observer.disconnect();
    expect(above).toEqual([]);
    expect(panel.section.querySelectorAll('.records-status')).toHaveLength(1);
    expect(tally()?.querySelector('.data-panel-word')?.textContent).toBe('Current');
    expect(tally()?.querySelector('.data-panel-pending')?.textContent).toBe('');
  });

  it('the_issue_detail_has_no_table_and_keeps_it_on_the_line_above_its_content', async () => {
    const panel = await drawn(DETAIL, [detail('Save draft', 'Issue **body**')]);
    const header = panel.section.querySelector(':scope > .data-panel-header');
    expect(header?.querySelector('.data-panel-word')?.textContent).toBe('Current');
    expect(panel.section.querySelector('.records-status')).toBeNull();
  });
});
