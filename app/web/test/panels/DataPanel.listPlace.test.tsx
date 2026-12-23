import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import type { PanelEntry, PanelResultContent } from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { PANEL, SPACE, issue, pageContent, pagedAnnouncement, pagedSummary } from '../fixtures/paging';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { geometry, ROW } from '../support/viewGeometry';

const HOST = 'host-1' as HostId;
const record = { type: 'object', properties: { id: { type: 'integer' }, title: { type: 'string' } } };
const UNPAGED_KIND: JsonObject = { record, view: { node: 'list', item: { node: 'text', value: '/title' } } };

const range = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => from + i);

function mount() {
  const port = new MemoryPanelPort();
  const props = (resultId: string): DataPanelProps => {
    const summary = pagedSummary(resultId);
    const entry: PanelEntry = { kind: 'listed', summary: {
      ...summary, plugin: { ...summary.plugin!, announcement: pagedAnnouncement(resultId) },
    } };
    return { hostId: HOST, space: SPACE, panelId: PANEL, focused: false, session: 1, connected: true, port, entry };
  };
  const rendered = render(<DataPanel {...props('10')} />);
  let results = 0;
  let kinds = 0;
  return {
    port,
    show: (resultId: string) => rendered.rerender(<DataPanel {...props(resultId)} />),
    async pull(numbers: readonly number[]) {
      await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(results));
      const send = port.resultSends[results]!;
      results += 1;
      const content: PanelResultContent = pageContent(send.resultId, numbers.map((n) => issue(n)), null);
      await act(async () => send.resolve(content));
      while (port.kindSends.length > kinds) {
        const kind = port.kindSends[kinds]!;
        kinds += 1;
        await act(async () => kind.resolve(UNPAGED_KIND));
      }
    },
  };
}

const list = () => screen.getByTestId<HTMLDivElement>('view-list');
const scroll = (top: number) => {
  list().scrollTop = top;
  fireEvent.scroll(list());
};

beforeEach(() => {
  geometry();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  forgetPanelView(HOST, SPACE, PANEL);
});

describe('an unpaged list', () => {
  it('an_unpaged_list_goes_to_the_top_on_a_newer_draw', async () => {
    const panel = mount();
    await panel.pull(range(1, 40));
    await screen.findByTestId('view-list');
    scroll(10 * ROW);
    const before = list();

    panel.show('20');
    await panel.pull(range(1, 40));
    await waitFor(() => expect(list()).not.toBe(before));

    expect(list().scrollTop).toBe(0);
  });
});
