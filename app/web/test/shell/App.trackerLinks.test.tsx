/** Links in the Tracker to panels and files of a space (#503). */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { HostView, ItemLink, TrackerItem } from '../../src/model/hosts';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode, LayoutTab } from '../../src/model/layout';
import { PanelRequestError, type PanelList, type PanelSummary } from '../../src/model/panels';
import { TRACKER_TAB } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, agent, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';
import { NOW, item } from '../support/trackerItems';

import { ALPHA, BETA, tile, layoutTab, ALPHA_TABS, linking, toPanel, mountApp, linkInPopup, pressLink, alert, shownSpace, shownPanelTab, focusedTile, settle, split } from '../support/pressApp';

beforeEach(() => {
  installTerminalDom();
});
afterEach(() => {
  vi.restoreAllMocks();
});

describe('a panel link shows the panel', () => {
  it('in a tab behind, and in a hidden layout tab', async () => {
    const { layoutPort } = await mountApp([linking(1, toPanel('p2', 'The plan')), linking(2, toPanel('p3'))]);
    expect(shownPanelTab()).toEqual(['p1']);
    await pressLink('Panel: The plan');
    expect(shownPanelTab()).toEqual(['p2']);
    await pressLink('Panel: p3');
    expect(shownPanelTab()).toEqual(['p3']);
    expect(layoutPort.calls.some((call) => call.kind === 'mutate')).toBe(false);
  });

  it('where it is, from the Tracker’s own tile, which does not take the focus back', async () => {
    await mountApp([linking(1, toPanel('p2'))], [layoutTab('main', split(tile('t1', ['p1', 'p2']), tile('t2', [TRACKER_TAB])))]);
    const own = within(document.querySelector('.tracker-tile') as HTMLElement).getByRole('button', { name: 'Panel: p2' });
    fireEvent.click(own, { detail: 1 });
    await act(async () => {});
    expect(focusedTile()).toBe('t1');
    expect(shownPanelTab()).toContain('p2');
  });

  it('and what became of the panel later is not told of a press that ended', async () => {
    const { list } = await mountApp([linking(1, toPanel('p2'))]);
    await pressLink('Panel: p2');
    await list(['p1', 'p3'], [], null);
    expect(alert()).toBeUndefined();
  });

  it('in the focused tile when no tile holds it', async () => {
    const { layoutPort, list } = await mountApp([linking(1, toPanel('p4'))]);
    await list(['p1', 'p2', 'p3', 'p4'], [], null);
    await pressLink('Panel: p4');
    expect(layoutPort.calls.filter((call) => call.kind === 'mutate').at(-1)).toMatchObject({
      ops: [expect.objectContaining({ panel: 'p4', tile: 't1' })],
    });
    expect(alert()).toBeUndefined();
  });

  it('and reopens a closed one', async () => {
    const { panels, list } = await mountApp([linking(1, toPanel('p4'))]);
    const reopen = vi.spyOn(panels, 'reopenPanel').mockResolvedValue();
    await list(['p1', 'p2', 'p3'], ['p4'], null);
    await pressLink('Panel: p4');
    expect(reopen).toHaveBeenCalledWith(HOST_A, ALPHA, 'p4', 't1');
  });

  it('or says that it is gone', async () => {
    await mountApp([linking(1, toPanel('gone', 'Migration plan'))]);
    await pressLink('Panel: Migration plan');
    expect(alert()).toBe('The panel "Migration plan" isn\'t there any more');
  });

  it('or that the layout is read-only, unless a tile holds it', async () => {
    const { layout, list, layoutPort } = await mountApp([linking(1, toPanel('p4')), linking(2, toPanel('p2'))]);
    await layout(ALPHA_TABS, true);
    await list(['p1', 'p2', 'p3', 'p4'], [], null);
    await pressLink('Panel: p4');
    expect(alert()).toBe('This layout is read-only');
    expect(layoutPort.calls.some((call) => call.kind === 'mutate')).toBe(false);
    await pressLink('Panel: p2');
    expect(shownPanelTab()).toEqual(['p2']);
  });
});

describe('a file link opens the file', () => {
  const PLAN: ItemLink = { file: 'docs/plan.md' };

  it('in the focused tile, once, and nothing before the press', async () => {
    const { panels, layout } = await mountApp([linking(1, PLAN)]);
    expect(panels.opens).toEqual([]);
    await pressLink('docs/plan.md');
    expect(panels.opens).toMatchObject([{ hostId: HOST_A, space: ALPHA, path: 'docs/plan.md', tile: 't1' }]);
    await settle(() => panels.opens[0]!.resolve('f1'));
    // The host makes it the shown one of its tile.
    await layout([layoutTab('main', { type: 'tile', id: 't1', panels: ['p1', 'p2', 'f1'], active: 'f1' }), ALPHA_TABS[1]!]);
    expect(shownPanelTab()).toEqual(['f1']);
    expect(panels.opens).toHaveLength(1);
  });

  it('from the Tracker’s tile too, which a press on a link does not focus', async () => {
    const { panels } = await mountApp([linking(1, PLAN)], [layoutTab('main', split(tile('t1', ['p1']), tile('t2', [TRACKER_TAB])))]);
    const own = within(document.querySelector('.tracker-tile') as HTMLElement).getByRole('button', { name: 'docs/plan.md' });
    fireEvent.click(own, { detail: 1 });
    await act(async () => {});
    expect(panels.opens).toMatchObject([{ tile: 't1' }]);
  });

  it('or shows the panel it has in a hidden layout tab', async () => {
    const { panels } = await mountApp([linking(1, PLAN)]);
    await pressLink('docs/plan.md');
    await settle(() => panels.opens[0]!.resolve('p3'));
    expect(shownPanelTab()).toEqual(['p3']);
  });

  it('or says why not, by its row', async () => {
    const { panels } = await mountApp([linking(1, PLAN)]);
    await pressLink('docs/plan.md');
    await settle(() => panels.opens[0]!.reject(new PanelRequestError('invalid_request', "The path leads outside the project")));
    expect(alert()).toBe('The path leads outside the project');
    // The next press starts clean.
    await pressLink('docs/plan.md');
    await settle(() => panels.opens[1]!.resolve('p2'));
    expect(alert()).toBeUndefined();
    expect(shownPanelTab()).toEqual(['p2']);
  });

  it('but not in a read-only layout', async () => {
    const { panels, layout } = await mountApp([linking(1, PLAN)]);
    await layout(ALPHA_TABS, true);
    await pressLink('docs/plan.md');
    expect(panels.opens).toEqual([]);
    expect(alert()).toBe('This layout is read-only');
  });

  it('and shows nothing once the user has moved on', async () => {
    const { panels } = await mountApp([linking(1, PLAN)]);
    await pressLink('docs/plan.md');
    fireEvent.keyDown(document.body, { key: 'a' });
    await settle(() => panels.opens[0]!.resolve('p2'));
    expect(shownPanelTab()).toEqual(['p1']);
    expect(alert()).toBeUndefined();
  });
});

describe('a refusal is told in the row of its press', () => {
  it('of a reopen', async () => {
    const { panels, list } = await mountApp([linking(1, toPanel('p4'))]);
    await list(['p1', 'p2', 'p3'], ['p4'], null);
    await pressLink('Panel: p4');
    await settle(() => panels.actions[0]!.reject(new PanelRequestError('invalid_request', 'panel.json is missing')));
    expect(alert()).toBe('panel.json is missing');
  });

  it('of the layout, and only while the press stands', async () => {
    const { layoutPort, list } = await mountApp([linking(1, toPanel('p4'))]);
    await list(['p1', 'p2', 'p3', 'p4'], [], null);
    const refuse = async () => {
      const request = String(layoutPort.calls.filter(({ kind }) => kind === 'watch' || kind === 'mutate').length) as DecimalU64;
      act(() => layoutPort.emit({ kind: 'error', hostId: HOST_A, request, code: 'invalid_request', message: 'no room' }));
      await act(async () => {});
    };
    await pressLink('Panel: p4');
    fireEvent.keyDown(document.body, { key: 'a' });
    await refuse();
    expect(alert()).toBeUndefined();
    await pressLink('Panel: p4');
    await refuse();
    expect(alert()).toBe('no room');
  });
});

describe('a press that the host has not answered in 10 seconds', () => {
  afterEach(() => {
    vi.useRealTimers();
  });
  const ask = async () => {
    const app = await mountApp([linking(1, { file: 'docs/plan.md' })]);
    vi.useFakeTimers();
    await pressLink('docs/plan.md');
    return app;
  };
  const pass = (ms: number) => act(() => vi.advanceTimersByTime(ms));

  it.each([
    ['refusal', (app: Awaited<ReturnType<typeof ask>>) => app.panels.opens[0]!.reject(new PanelRequestError('invalid_request', 'too late'))],
    ['panel', (app: Awaited<ReturnType<typeof ask>>) => app.panels.opens[0]!.resolve('p3')],
  ])('says so in its row, and a later %s changes nothing', async (_name, late) => {
    const app = await ask();
    await pass(9_999);
    expect(alert()).toBeUndefined();
    await pass(1);
    expect(alert()).toBe("The host hasn't answered yet.");
    await settle(() => late(app));
    expect(alert()).toBe("The host hasn't answered yet.");
    expect(shownPanelTab()).toEqual(['p1']);
  });

  it('says nothing once the user has moved on, or the host has answered', async () => {
    await ask();
    fireEvent.keyDown(document.body, { key: 'a' });
    await pass(10_000);
    expect(alert()).toBeUndefined();
    vi.useRealTimers();
    cleanup();
    const app = await ask();
    await settle(() => app.panels.opens[0]!.resolve('new'));
    await pass(10_000);
    expect(alert()).toBeUndefined();
  });
});

describe('a link into another space', () => {
  it.each([
    ['panel', toPanel('q1'), 'Panel: q1'],
    ['file', { file: 'a.md' }, 'a.md'],
  ])('waits for that space: %s', async (kind, link, name) => {
    const { panels, answer } = await mountApp([linking(1, link as ItemLink, BETA)]);
    await pressLink(name);
    expect(shownSpace()).toBe('beta');
    expect(panels.opens).toEqual([]);
    await answer();
    if (kind === 'file') {
      expect(panels.opens).toMatchObject([{ space: BETA, path: 'a.md', tile: 'b1' }]);
      await settle(() => panels.opens[0]!.resolve('q1'));
    }
    expect(shownPanelTab()).toEqual(['q1']);
    expect(focusedTile()).toBe('b1');
  });

  it('a newer choice wins', async () => {
    const { panels, layout, list } = await mountApp([linking(1, { file: 'a.md' }, BETA), linking(2, toPanel('p2'))]);
    await pressLink('a.md');
    await pressLink('Panel: p2');
    expect(shownSpace()).toBe('alpha');
    await layout(ALPHA_TABS);
    await list(['p1', 'p2', 'p3']);
    expect(shownPanelTab()).toEqual(['p2']);
    expect(panels.opens).toEqual([]);
  });

  it('is dropped with its host, and its links are off meanwhile', async () => {
    const { panels, answer, hosts } = await mountApp([linking(1, { file: 'a.md' }, BETA)]);
    await pressLink('a.md');
    await hosts(false);
    const off = await linkInPopup('a.md: mac is offline');
    expect(off.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(off, { detail: 1 });
    await hosts(true);
    await answer();
    expect(panels.opens).toEqual([]);
  });
});
