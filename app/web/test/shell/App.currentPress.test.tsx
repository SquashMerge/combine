/** One press at a time may show a panel, move the tile focus or change the layout tab (#503). */
import { act, cleanup, fireEvent, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ItemLink } from '../../src/model/hosts';
import type { DecimalU64, TermId } from '../../src/model/ids';
import type { LayoutTab } from '../../src/model/layout';
import { PanelRequestError } from '../../src/model/panels';
import { ACTIVE_TERMINAL_TAB, TRACKER_TAB, terminalTabId } from '../../src/model/terminalTabs';
import { HOST_A } from '../support/snapshots';
import {
  ALPHA, focusedTile, layoutTab, linking, mountApp, press, pressLink, settle, shownSpace, split, tile, toPanel,
} from '../support/pressApp';
import { installTerminalDom } from '../support/terminalDom';

type App = Awaited<ReturnType<typeof mountApp>>;

const PINNED = terminalTabId('core-a', 'term-1' as TermId)!;
const REVIEW = layoutTab('lt-1', tile('r1', ['p5']), 'Review');
const TABS = [layoutTab('main', split(tile('t1', ['p1', 'p2']), tile('t2', ['p3']))), REVIEW];
/** The daemon's tile t1 or t2 with `panel` added in front. */
const inFront = (panel: string, at: 't1' | 't2' = 't1'): LayoutTab[] => {
  const holding = (id: string, panels: string[]) =>
    (id === at ? { type: 'tile' as const, id, panels: [...panels, panel], active: panel } : tile(id, panels));
  return [layoutTab('main', split(holding('t1', ['p1', 'p2']), holding('t2', ['p3']))), REVIEW];
};
const behindInReview = (panel: string) => [TABS[0]!, layoutTab('lt-1', tile('r1', ['p5', panel]), 'Review')];

const click = async (element: Element) => {
  fireEvent.mouseDown(element, { detail: 1 });
  fireEvent.click(element, { detail: 1 });
  await act(async () => {});
};
/** Picks an entry of the palette with the keyboard only. */
const byPalette = async (query: string, entry: RegExp) => {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  fireEvent.change(screen.getByRole('combobox'), { target: { value: query } });
  const wanted = await screen.findByRole('option', { name: entry });
  for (const _ of screen.getAllByRole('option')) {
    if (wanted.getAttribute('aria-selected') === 'true') break;
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'ArrowDown' });
  }
  expect(wanted.getAttribute('aria-selected')).toBe('true');
  fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter' });
  await act(async () => {});
};
const shownIn = (id: string) => document.querySelector(`[data-tile-id="${id}"] [role="tab"][aria-selected="true"]`)?.textContent;
const tab = (panel: string) => [...document.querySelectorAll('.tile [role="tab"]')].find(({ textContent }) => textContent === panel)!;
const seen = () => ({ space: shownSpace(), tile: focusedTile(), t1: shownIn('t1'), t2: shownIn('t2'), r1: shownIn('r1') });

const requestOf = ({ layoutPort }: App) =>
  String(layoutPort.calls.filter(({ kind }) => kind === 'watch' || kind === 'mutate').length) as DecimalU64;
const noRoom = (app: App) => {
  const request = requestOf(app);
  return () => app.layoutPort.emit({ kind: 'error', hostId: HOST_A, request, code: 'invalid_request', message: 'no room' });
};
const refusal = new PanelRequestError('invalid_request', 'no');

interface Way {
  link?: ItemLink;
  /** Whether the panel is closed or listed, before it is asked for. */
  closed?: true;
  listed?: true;
  ask: (app: App) => Promise<void>;
  /** The host's answer, apart from the layout. A change of the layout has none. */
  reply?: (app: App) => void;
  refuse: (app: App) => () => void;
}

const WAYS: Record<string, Way> = {
  'a link to a panel': {
    link: toPanel('new'), closed: true,
    ask: () => pressLink('Panel: new'),
    reply: ({ panels }) => panels.actions[0]!.resolve(),
    refuse: ({ panels }) => () => panels.actions[0]!.reject(refusal),
  },
  'a link to a panel in no tile': { link: toPanel('new'), listed: true, ask: () => pressLink('Panel: new'), refuse: noRoom },
  'a link to a file': {
    link: { file: 'new.md' },
    ask: () => pressLink('new.md'),
    reply: ({ panels }) => panels.opens[0]!.resolve('new'),
    refuse: ({ panels }) => () => panels.opens[0]!.reject(refusal),
  },
  'a reopen from the palette': {
    closed: true,
    ask: () => byPalette('new', /new.*closed/),
    reply: ({ panels }) => panels.actions[0]!.resolve(),
    refuse: ({ panels }) => () => panels.actions[0]!.reject(refusal),
  },
  'a panel from the palette': { listed: true, ask: () => byPalette('new', /^new/), refuse: noRoom },
};

const CHOICES: Record<string, () => Promise<void>> = {
  'a press in another tile': () => click(document.querySelector('[data-tile-id="t2"] .tile-body')!),
  'a panel tab, by key': async () => {
    fireEvent.click(tab('p2'), { detail: 0 });
    await act(async () => {});
  },
  'a panel from the palette, by key': () => byPalette('p3', /^p3/),
  'another layout tab': () => click(screen.getByRole('tab', { name: 'Review' })),
  'another layout tab, by key': () => byPalette('Review', /Go to tab: Review/),
  'another space': () => press(/^beta/),
};

async function asked(name: string, fakeTime = false) {
  const way = WAYS[name]!;
  const app = await mountApp(way.link === undefined ? [] : [linking(1, way.link)], TABS);
  await app.list(['p1', 'p2', 'p3', 'p5', ...(way.listed === true ? ['new'] : [])], way.closed === true ? ['new'] : [], null);
  if (fakeTime) vi.useFakeTimers();
  await way.ask(app);
  return {
    ...app,
    refuse: way.refuse(app),
    reply: async () => {
      if (way.reply !== undefined) await settle(() => way.reply!(app));
    },
  };
}

const ORDERS = ['the reply first', 'the layout first'] as const;
/** The answer and the layout, in the order named. */
async function arrive({ reply, layout }: Awaited<ReturnType<typeof asked>>, order: string, tabs: LayoutTab[]) {
  if (order === 'the reply first') await reply();
  await layout(tabs);
  if (order === 'the layout first') await reply();
}

beforeEach(() => {
  installTerminalDom();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe.each(Object.keys(WAYS))('%s', (way) => {
  it.each(ORDERS)('is shown and focused where it lands, in a hidden layout tab too: %s', async (order) => {
    await arrive(await asked(way), order, inFront('new', 't2'));
    expect(seen()).toMatchObject({ tile: 't2', t1: 'p1', t2: 'new' });
    cleanup();
    await arrive(await asked(way), order, behindInReview('new'));
    expect(seen()).toMatchObject({ tile: 'r1', r1: 'new' });
  });

  it.each(Object.keys(CHOICES).flatMap((choice) => ORDERS.map((order) => [choice, order] as const)))(
    'changes nothing in sight after %s: %s',
    async (choice, order) => {
      for (const tabs of [inFront('new'), behindInReview('new')]) {
        const app = await asked(way);
        await CHOICES[choice]!();
        if (choice === 'another space') {
          // The space it was asked in is no longer watched; the layout there comes on the way back.
          const chosen = seen();
          await app.reply();
          expect(seen()).toEqual(chosen);
          await press(/^alpha/);
          await app.layout(tabs);
          expect(seen()).toMatchObject({ tile: 't1', t1: 'p1', t2: 'p3' });
        } else {
          const chosen = seen();
          await arrive(app, order, tabs);
          expect(seen()).toEqual(chosen);
          // It is placed all the same.
          if (tabs[0] !== TABS[0] && chosen.t1 !== undefined) expect(tab('new')).toBeDefined();
        }
        cleanup();
      }
    },
  );

  it('that is refused leaves nothing for another window to set off', async () => {
    const app = await asked(way);
    const before = seen();
    await settle(app.refuse);
    await app.layout(inFront('new', 't2'));
    expect(seen()).toEqual({ ...before, t2: 'new' });
  });
});

it('an entry of the palette that opens nothing retires a press too', async () => {
  const app = await asked('a reopen from the palette');
  await byPalette('Rename tab', /^Rename tab/);
  const chosen = seen();
  await app.layout(inFront('new', 't2'));
  expect(seen()).toEqual(chosen);
});

it('one left for another layout tab changes nothing there, even where it lands in front', async () => {
  const app = await asked('a reopen from the palette');
  await CHOICES['another layout tab, by key']!();
  await app.layout([TABS[0]!, layoutTab('lt-1', { type: 'tile', id: 'r1', panels: ['p5', 'new'], active: 'new' }, 'Review')]);
  expect(seen()).toMatchObject({ tile: 'r1', r1: 'p5' });
});

describe('Open file…', () => {
  const open = async () => {
    const app = await mountApp([], TABS);
    await byPalette('Open file', /Open file/);
    await settle(() => app.panels.lists[0]!.resolve({ files: ['new.md'], truncated: false } as never));
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter' });
    await act(async () => {});
    expect(app.panels.opens).toHaveLength(1);
    return { ...app, refuse: () => {}, reply: () => settle(() => app.panels.opens[0]!.resolve('new')) };
  };

  it.each(ORDERS)('shows the file where it lands, in a hidden layout tab too: %s', async (order) => {
    await arrive(await open(), order, inFront('new'));
    expect(seen()).toMatchObject({ tile: 't1', t1: 'new' });
    cleanup();
    await arrive(await open(), order, behindInReview('new'));
    expect(seen()).toMatchObject({ tile: 'r1', r1: 'new' });
  });

  // Its dialog takes every press until the reply.
  it.each(Object.keys(CHOICES).filter((choice) => choice !== 'another space'))('changes nothing in sight after %s', async (choice) => {
    for (const tabs of [inFront('new'), behindInReview('new')]) {
      const { reply, layout } = await open();
      await reply();
      await CHOICES[choice]!();
      const chosen = seen();
      await layout(tabs);
      expect(seen()).toEqual(chosen);
      cleanup();
    }
  });
});

describe('a terminal of the rail', () => {
  const beside = [
    layoutTab('main', split(split(tile('t1', ['p1', 'p2']), tile('n1', [PINNED])), tile('t2', ['p3']))), REVIEW,
  ];
  const ask = async () => {
    const app = await mountApp([], TABS);
    await click(document.querySelector('[data-term-id="term-1"] button')!);
    expect(app.layoutPort.calls.at(-1)).toMatchObject({ kind: 'mutate' });
    return app;
  };

  it('takes the tile focus in its new tile', async () => {
    const { layout } = await ask();
    await layout(beside);
    expect(focusedTile()).toBe('n1');
  });

  it.each(Object.keys(CHOICES).filter((choice) => choice !== 'another space'))('changes nothing in sight after %s', async (choice) => {
    const { layout } = await ask();
    await CHOICES[choice]!();
    const chosen = seen();
    await layout(beside);
    expect(seen()).toEqual(chosen);
  });

  it('that is refused leaves nothing for another window to set off', async () => {
    const app = await ask();
    await settle(noRoom(app));
    await app.layout(beside);
    expect(focusedTile()).toBe('t1');
  });
});

describe('while a press that was moved on from is on its way', () => {
  const back = () => CHOICES['a panel tab, by key']!();
  const toP1 = async () => {
    fireEvent.click(tab('p1'), { detail: 0 });
    await act(async () => {});
  };
  const holding = (first: string[], front: string, second = ['p3'], frontOfSecond = second[0]!): LayoutTab[] => [
    layoutTab('main', split(
      { type: 'tile', id: 't1', panels: first, active: front }, { type: 'tile', id: 't2', panels: second, active: frontOfSecond },
    )),
    REVIEW,
  ];

  it('any arrival stays behind in every tile, for good, and later ones come to the front again', async () => {
    const app = await asked('a link to a file');
    await back();
    await app.layout(holding(['p1', 'p2'], 'p1', ['p3', 'other'], 'other'));
    expect(seen()).toMatchObject({ tile: 't1', t1: 'p2', t2: 'p3' });
    await toP1();
    await back();
    await settle(app.refuse);
    expect(seen()).toMatchObject({ t1: 'p2', t2: 'p3' });
    await app.layout(holding(['p1', 'p2', 'later'], 'later', ['p3', 'other'], 'other'));
    expect(seen()).toMatchObject({ t1: 'later', t2: 'p3' });
  });

  it('two files that land the other way round change nothing', async () => {
    const app = await mountApp([linking(1, { file: 'a.md' }), linking(2, { file: 'b.md' })], TABS);
    await pressLink('a.md');
    await pressLink('b.md');
    await back();
    await app.layout(holding(['p1', 'p2', 'file-b'], 'file-b'));
    await app.layout(holding(['p1', 'p2', 'file-b', 'file-a'], 'file-a'));
    await settle(() => app.panels.opens[0]!.resolve('file-a'));
    await settle(() => app.panels.opens[1]!.resolve('file-b'));
    expect(shownIn('t1')).toBe('p2');
  });

  it.each([
    ['the active terminal', /Show the active terminal here/, ACTIVE_TERMINAL_TAB],
    ['the Tracker', /Show the tracker here/, TRACKER_TAB],
  ])('%s shown here stays behind a newer panel tab', async (_name, entry, panel) => {
    const app = await mountApp([], TABS);
    await byPalette('here', entry);
    await back();
    await app.layout(holding(['p1', 'p2', panel], panel));
    expect(shownIn('t1')).toBe('p2');
  });

  it('a reopen that the daemon puts in another tile stays behind there', async () => {
    const app = await asked('a reopen from the palette');
    await CHOICES['a press in another tile']!();
    await app.layout([layoutTab('main', { type: 'tile', id: 't2', panels: ['p3', 'new'], active: 'new' }), REVIEW]);
    expect(shownIn('t2')).toBe('p3');
  });

  it('it is over once its layout came, also one that was never drawn', async () => {
    const app = await asked('a panel from the palette');
    await back();
    const snapshotOf = (revision: string, tabs: LayoutTab[]) =>
      ({ space: ALPHA, layoutRevision: revision as DecimalU64, tabs, readOnly: false, error: null, dropped: null });
    const request = requestOf(app);
    await act(async () => {
      app.layoutPort.push(HOST_A, snapshotOf('3', inFront('new')), request);
      app.layoutPort.push(HOST_A, snapshotOf('4', holding(['p1', 'p2'], 'p1')));
    });
    act(() => app.layoutPort.push(HOST_A, snapshotOf('5', inFront('new'))));
    await act(async () => {});
    expect(shownIn('t1')).toBe('new');
  });

  it('and 10 seconds after it was made at the latest', async () => {
    const app = await asked('a link to a file', true);
    act(() => vi.advanceTimersByTime(6_000));
    await back();
    act(() => vi.advanceTimersByTime(3_999));
    await app.layout(inFront('early'));
    expect(shownIn('t1')).toBe('p2');
    act(() => vi.advanceTimersByTime(1));
    await app.layout(holding(['p1', 'p2', 'early', 'late'], 'late'));
    expect(shownIn('t1')).toBe('late');
  });

  it.each(Object.keys(WAYS))('the panel a tile keeps is never unmounted, and the focus stays in it: %s', async (way) => {
    const app = await asked(way);
    const body = document.querySelector('[data-tile-id="t2"] .tile-body')!;
    await click(body);
    // What the user types in, inside the panel that is drawn.
    const inside = body.querySelector<HTMLElement>('.panel-view, [data-panel-id], [tabindex]')!;
    const input = inside.appendChild(document.createElement('input'));
    act(() => input.focus());
    await app.layout(holding(['p1', 'p2'], 'p1', ['p3', 'new'], 'new'));
    expect(shownIn('t2')).toBe('p3');
    expect(inside.isConnected).toBe(true);
    expect(document.activeElement).toBe(input);
  });
});

describe('a press made 10 seconds ago changes nothing any more', () => {
  const pass = (ms: number) => act(() => vi.advanceTimersByTime(ms));
  const behind = (panel: string): LayoutTab[] =>
    [layoutTab('main', split(tile('t1', ['p1', 'p2', panel]), tile('t2', ['p3']))), REVIEW];

  it.each([[9_999, 'new'], [10_000, 'p1']])('in the hidden tab it was left in: after %i ms it shows %s', async (ms, shown) => {
    const app = await asked('a link to a panel', true);
    await CHOICES['another layout tab']!();
    pass(ms);
    await app.layout(behind('new'));
    await click(screen.getByRole('tab', { name: 'Tab 1' }));
    expect(shownIn('t1')).toBe(shown);
  });

  it.each([[9_999, 'r1'], [10_000, 't1']])('where its panel went before it was drawn: after %i ms the focus is in %s', async (ms, focused) => {
    const app = await asked('a link to a file', true);
    await app.reply();
    const push = (revision: string, tabs: LayoutTab[]) => app.layoutPort.push(HOST_A, {
      space: ALPHA, layoutRevision: revision as DecimalU64, tabs, readOnly: false, error: null, dropped: null,
    });
    act(() => {
      push('3', inFront('new'));
      push('4', TABS);
    });
    pass(ms);
    act(() => push('5', behindInReview('new')));
    await act(async () => {});
    expect(focusedTile()).toBe(focused);
  });

  it('and what a slow host places then takes no focus', async () => {
    const app = await asked('a link to a file', true);
    pass(10_000);
    await app.reply();
    await app.layout(behindInReview('new'));
    expect(seen()).toMatchObject({ tile: 't1', t1: 'p1' });
  });
});
