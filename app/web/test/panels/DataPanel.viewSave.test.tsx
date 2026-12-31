import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { PanelRequestError, type PanelEntry, type PanelResultContent } from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
// Loaded up front: under fake timers a test can't wait for the renderer's first import.
import '../../src/renderers/records/render';
import { KIND_HASH, PANEL, SPACE, issue, pageContent, pagedSummary } from '../fixtures/paging';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { geometry, ROW } from '../support/viewGeometry';

const HOST = 'host-1' as HostId;
const OTHER_HASH = 'e5'.repeat(32);
const SAVE_MS = 500;

const KIND: JsonObject = {
  record: { type: 'object', properties: { id: { type: 'integer' }, title: { type: 'string' } } },
  paging: { mode: 'append', key: '/id' },
  view: { node: 'table', columns: [{ label: 'Title', sort: '/title', filter: true, cell: { node: 'text', value: '/title' } }] },
};

const records = Array.from({ length: 40 }, (_, i) => issue(i + 1));

/** Answers pulls at once, or with `gone`, refuses them, or holds them. */
class Port extends MemoryPanelPort {
  answer: 'rows' | 'gone' | 'held' = 'rows';
  hash = KIND_HASH;
  rows = records;

  override fetchResult(_host: HostId, _space: string, _panel: string, resultId: DecimalU64): Promise<PanelResultContent> {
    if (this.answer === 'held') return new Promise(() => {});
    if (this.answer === 'gone') return Promise.reject(new PanelRequestError('result_gone', 'gone'));
    return Promise.resolve({ ...pageContent(resultId, this.rows, null), kindHash: this.hash });
  }

  override fetchKind(): Promise<JsonObject> {
    return Promise.resolve(KIND);
  }
}

type State = 'listed' | 'error' | 'untrusted' | 'cleared';

interface Shown {
  state?: State;
  resultId?: string;
  hash?: string;
  connected?: boolean;
  stored?: unknown;
}

function entry({ state = 'listed', resultId = '10', hash = KIND_HASH }: Shown): PanelEntry {
  const summary = pagedSummary(resultId);
  const plugin = { ...summary.plugin!, kind: { id: 'gh/issues', hash } };
  const announcement = state === 'listed' || state === 'untrusted' ? plugin.announcement : null;
  return {
    kind: 'listed',
    summary: {
      ...summary,
      state: state === 'untrusted' ? 'untrusted' : state === 'error' ? 'failed' : 'validated',
      error: state === 'error' ? { code: 'loader_failed', message: 'boom', line: null, column: null, snippet: null } : null,
      plugin: { ...plugin, announcement },
    },
  };
}

const tick = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const flush = async () => {
  for (let i = 0; i < 4; i += 1) await tick();
};

async function mount(first: Shown = {}, extra: Partial<DataPanelProps> = {}, port = new Port()) {
  let shown: Shown = { stored: null, connected: true, ...first };
  const saved = vi.fn<(value: JsonObject | null) => void>();
  const props = (): DataPanelProps => ({
    hostId: HOST, space: SPACE, panelId: PANEL, focused: false, session: 1, connected: shown.connected!, port,
    entry: entry(shown), storedView: shown.stored, onPanelView: saved, ...extra,
  });
  const rendered = render(<DataPanel {...props()} />);
  await flush();
  return {
    port,
    saved,
    unmount: () => rendered.unmount(),
    async show(next: Shown) {
      shown = { ...shown, ...next };
      rendered.rerender(<DataPanel {...props()} />);
      await flush();
    },
  };
}

const scroller = () => document.querySelector<HTMLElement>('.records-scroller')!;
const scroll = (top: number) => {
  scroller().scrollTop = top;
  fireEvent.scroll(scroller());
};
const at = (n: number, offset = -10) => ({
  version: 1, kind: KIND_HASH, sites: { '': { place: { key: String(n), index: n - 1, offset, left: 0 } } },
});

beforeEach(() => {
  vi.useFakeTimers();
  geometry();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  forgetPanelView(HOST, SPACE, PANEL);
});

describe('what a panel saves of how it was left', () => {
  const STATES: Record<string, { show: Shown; answer?: Port['answer'] }> = {
    loading: { show: {}, answer: 'held' },
    error: { show: { state: 'error' } },
    untrusted: { show: { state: 'untrusted' } },
    result_gone: { show: {}, answer: 'gone' },
    cleared: { show: { state: 'cleared' } },
  };

  it.each(Object.keys(STATES))('writes_nothing_while_%s', async (name) => {
    const { show, answer = 'rows' } = STATES[name]!;
    const port = new Port();
    port.answer = answer;
    const panel = await mount({ ...show, stored: at(21) }, {}, port);
    expect(document.querySelector('.records-scroller')).toBeNull();
    await tick(SAVE_MS * 2);
    panel.unmount();
    expect(panel.saved).not.toHaveBeenCalled();
  });

  it('a_kind_change_inside_the_save_delay_leaves_the_stored_entry', async () => {
    const panel = await mount();
    scroll(5 * ROW + 10);
    await tick(SAVE_MS - 100);
    panel.port.hash = OTHER_HASH;
    await panel.show({ resultId: '20', hash: OTHER_HASH });
    expect(document.querySelector(`[data-kind-hash="${OTHER_HASH}"]`)).not.toBeNull();
    await tick(SAVE_MS * 2);
    panel.unmount();
    expect(panel.saved).not.toHaveBeenCalled();
  });

  it('nothing_is_removed_before_a_draw_is_committed', async () => {
    const port = new Port();
    port.answer = 'held';
    const panel = await mount({ stored: at(21) }, {}, port);
    await panel.show({ connected: false });
    await panel.show({ connected: true, resultId: '20' });
    await tick(SAVE_MS * 2);
    expect(panel.saved).not.toHaveBeenCalled();
    port.answer = 'rows';
    await panel.show({ resultId: '30' });
    await tick(SAVE_MS * 2);
    expect(scroller().scrollTop).toBe(20 * ROW + 10);
    panel.unmount();
    expect(panel.saved).not.toHaveBeenCalled();
  });

  it('leaves_an_unreadable_entry_until_a_change', async () => {
    const panel = await mount({ stored: { version: 99, sites: {} } });
    await tick(SAVE_MS * 2);
    expect(panel.saved).not.toHaveBeenCalled();
    scroll(5 * ROW + 10);
    await tick(SAVE_MS);
    expect(panel.saved.mock.calls).toEqual([[at(6)]]);
  });

  it('an_unsent_change_is_lost_on_quit_and_sent_on_unmount', async () => {
    const panel = await mount();
    scroll(5 * ROW + 10);
    // A quit runs nothing: what the delay still holds was never sent.
    await tick(SAVE_MS - 1);
    expect(panel.saved).not.toHaveBeenCalled();
    panel.unmount();
    expect(panel.saved.mock.calls).toEqual([[at(6)]]);
    await tick(SAVE_MS * 2);
    expect(panel.saved).toHaveBeenCalledTimes(1);
  });

  it('one_write_after_the_last_scroll', async () => {
    const panel = await mount();
    for (let row = 1; row <= 10; row += 1) {
      scroll(row * ROW + 10);
      await tick(SAVE_MS - 100);
    }
    expect(panel.saved).not.toHaveBeenCalled();
    await tick(100);
    expect(panel.saved.mock.calls).toEqual([[at(11)]]);
    await tick(SAVE_MS * 2);
    panel.unmount();
    expect(panel.saved).toHaveBeenCalledTimes(1);
  });

  it('a_place_that_only_updates_change_is_stored_with_the_users_next_act_or_when_the_panel_goes', async () => {
    const panel = await mount();
    scroll(5 * ROW + 10);
    await tick(SAVE_MS);
    expect(panel.saved.mock.calls).toEqual([[at(6)]]);
    // Rows come and go above, as in a table that follows a process list.
    const update = async (n: number) => {
      panel.port.rows = [...Array.from({ length: n }, (_, i) => issue(100 + i)), ...records.slice(n % 2)];
      await panel.show({ resultId: String(20 + n) });
      await tick(SAVE_MS * 2);
    };
    for (let n = 1; n <= 5; n += 1) await update(n);
    expect(panel.saved).toHaveBeenCalledTimes(1);
    scroll(scroller().scrollTop + ROW);
    await tick(SAVE_MS);
    expect(panel.saved).toHaveBeenCalledTimes(2);
    await update(6);
    expect(panel.saved).toHaveBeenCalledTimes(2);
    panel.unmount();
    expect(panel.saved).toHaveBeenCalledTimes(3);
  });

  it('the_top_is_one_place_whichever_row_is_there', async () => {
    const panel = await mount();
    fireEvent.click(document.querySelector('.records-header button, .records-header')!);
    await tick(SAVE_MS);
    expect(panel.saved).toHaveBeenCalledTimes(1);
    for (let n = 1; n <= 5; n += 1) {
      panel.port.rows = records.slice(n);
      await panel.show({ resultId: String(20 + n) });
      await tick(SAVE_MS * 2);
    }
    panel.unmount();
    expect(panel.saved).toHaveBeenCalledTimes(1);
  });

  it('a_private_view_stores_nothing', async () => {
    for (const stored of [null, at(21)]) {
      const panel = await mount({ stored }, { privateView: true });
      expect(scroller().scrollTop).toBe(0);
      scroll(5 * ROW + 10);
      await tick(SAVE_MS * 2);
      panel.unmount();
      expect(panel.saved).not.toHaveBeenCalled();
    }
  });
});
