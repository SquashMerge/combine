import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelEntry, PanelResultContent, ResultAnnouncement } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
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
  const props = (resultId: string): DataPanelProps => ({
    hostId: HOST, space: '/work', panelId: 'p', focused: false, session: 1, connected: true,
    now: () => NOW, port, entry: entry(panel, resultId),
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
  const announce = async (resultId: string) => {
    const sends = port.resultSends.length;
    view.rerender(<DataPanel {...props(resultId)} />);
    await waitFor(() => expect(port.resultSends).toHaveLength(sends + 1));
  };
  const deliver = (resultId: string, records: JsonObject[]) =>
    act(async () => port.resultSends.at(-1)!.resolve(content(panel, resultId, records)));
  return { port, section, announce, deliver };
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
    const table = document.querySelector('.records-table');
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
    // The refresh takes the newer rows in place, as a records table does (Refresh in place).
    expect.soft(document.querySelector('.records-table')).toBe(table);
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
