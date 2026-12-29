/** The one place that opens, places, hides and ends web pages (#458). */
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import { type PageSelection, type PageTile, WebPages } from '../../src/panels/webPages';
import type { PageRef } from '../../src/model/webPage';
import { HOST_A } from '../support/snapshots';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';

const page = (panel: string): PageRef => ({ hostId: HOST_A, space: '/work', panel });
const PROBLEM = { type: 'page', text: 'no' } as const;

let port: MemoryWebPagePort;
let clock: number;
let pages: WebPages;

function tile(width = 400): PageTile & { onPress: Mock<() => void>; onLeave: Mock<() => void> } {
  const hole = document.createElement('div');
  hole.getBoundingClientRect = () => new DOMRect(10, 20, width, 300);
  document.body.append(hole);
  return { hole, onPress: vi.fn<() => void>(), onLeave: vi.fn<() => void>() };
}

const phase = (panel: string) => pages.view(page(panel)).phase;

beforeEach(async () => {
  port = new MemoryWebPagePort();
  clock = 1_000_000;
  pages = new WebPages(port, () => clock);
  await Promise.resolve();
});

afterEach(() => {
  pages.dispose();
  vi.useRealTimers();
  document.body.replaceChildren();
});

describe('one view per page', () => {
  it('opens a page hidden, and shows it at its place once it is loaded', () => {
    pages.attach(page('a'), tile());
    const place = { x: 10, y: 20, width: 400, height: 300, under: false };
    expect(port.calls).toEqual([{ call: 'open', panel: 'a', opened: 1, place }]);
    port.say('a', { type: 'loading', version: 'v1' });
    expect(port.of('show')).toEqual([]);
    port.say('a', { type: 'loaded', version: 'v1' });
    expect(port.calls.slice(1)).toEqual([
      { call: 'place', panel: 'a', opened: 1, place }, { call: 'show', panel: 'a', opened: 1, visible: true },
    ]);
  });

  it('shows a page that is slow to load as it is', () => {
    vi.useFakeTimers();
    pages.attach(page('a'), tile());
    port.say('a', { type: 'loading', version: 'v1' });
    vi.advanceTimersByTime(1_400);
    expect(port.of('show')).toEqual([]);
    vi.advanceTimersByTime(200);
    expect(port.last('show')).toMatchObject({ visible: true });
  });

  it('draws it where it was shown last, and hands it back', () => {
    const [first, second] = [tile(400), tile(200)];
    pages.attach(page('a'), first);
    port.say('a', { type: 'loaded', version: 'v1' });
    const gone = pages.attach(page('a'), second);
    expect(pages.view(page('a')).tile).toBe(second);
    expect(port.last('place')).toMatchObject({ place: { width: 200 } });
    pages.showHere(page('a'), first);
    expect(pages.view(page('a')).tile).toBe(first);
    pages.showHere(page('a'), second);
    gone();
    expect(pages.view(page('a')).tile).toBe(first);
    expect(port.of('open')).toHaveLength(1);
  });

  it('hands on what a page selects, and knows when that view is gone', () => {
    let view = 4;
    const wants = (call: number, by = port.by({ view })) => port.say('a', { type: 'select', by, call, key: 'issue', valueJson: '1' });
    const document = (number = 1) => port.say('a', { type: 'document', view, document: number });
    pages.attach(page('a'), tile());
    port.say('a', { type: 'loading', version: 'v1' });
    document();
    wants(1);
    expect(port.answers).toEqual([{ view: 4, call: 1, problem: { why: 'refused', text: 'Nothing can be selected here.' } }]);
    const asked: PageSelection[] = [];
    pages.selectWith((selection) => asked.push(selection));
    wants(2);
    expect(asked[0]).toMatchObject({ page: page('a'), key: 'issue', valueJson: '1' });
    // The page that loaded is the one that asked.
    port.say('a', { type: 'loaded', version: 'v1' });
    expect(asked[0]!.current()).toBe(true);
    port.say('a', { type: 'unsettled', unsettled: true });
    expect(asked[0]!.current()).toBe(false);
    port.say('a', { type: 'unsettled', unsettled: false });
    expect(asked[0]!.current()).toBe(true);
    asked[0]!.done(null);
    asked[0]!.done({ why: 'dropped', text: '' });
    expect(port.answers.slice(1)).toEqual([{ view: 4, call: 2, problem: null }]);
    const ends: (() => void)[] = [
      () => pages.reload(page('a')),
      () => port.say('a', { type: 'loading', version: 'v2' }),
      () => port.say('a', { type: 'not_allowed' }),
      () => port.say('a', { type: 'crashed' }),
      () => pages.stop(page('a')),
    ];
    for (const end of [
      ...ends,
      // The page loaded itself again, or another of its files.
      () => document(2),
      () => pages.watch(),
    ]) {
      if (pages.view(page('a')).phase.type === 'idle') pages.load(page('a'));
      view += 1;
      document();
      wants(3);
      const last = asked.at(-1)!;
      expect(last.current()).toBe(true);
      end();
      expect(last.current()).toBe(false);
    }
    expect(asked).toHaveLength(3 + ends.length);
    // What was said before Reload arrives after it, also that the old view had yet another document.
    view += 1;
    document();
    const [before, next] = [port.by({ view }), port.by({ view, document: 2 })];
    pages.reload(page('a'));
    wants(4, before);
    expect(asked.at(-1)!.current()).toBe(false);
    document(2);
    wants(5, next);
    expect(asked.at(-1)!.current()).toBe(false);
    view += 1;
    document();
    wants(6);
    expect(asked.at(-1)!.current()).toBe(true);
  });

  it("counts above the window's document before it, so that a late word of that one is old", () => {
    const origin = vi.spyOn(performance, 'timeOrigin', 'get').mockReturnValue(1_000.4);
    const before = new WebPages(port);
    for (let n = 0; n < 5; n += 1) before.watch();
    const last = port.watching;
    before.dispose();
    origin.mockReturnValue(2_000.4);
    new WebPages(port).watch();
    expect(port.watching).toBeGreaterThan(last);
    origin.mockRestore();
  });

  it('ends a page with its panel and with its host, and no other', () => {
    for (const panel of ['a', 'b']) pages.attach(page(panel), tile())();
    pages.keep(HOST_A, '/other', new Set());
    pages.keepHosts(new Set([HOST_A]));
    expect(port.of('drop')).toEqual([]);
    pages.keep(HOST_A, '/work', new Set(['b']));
    expect(port.of('drop')).toEqual([{ call: 'drop', panel: 'a', opened: 1 }]);
    pages.keepHosts(new Set());
    expect(port.last('drop')).toMatchObject({ panel: 'b' });
  });
});

describe('visibility_and_limit', () => {
  it('keeps a hidden page loaded, and shows it again as it is', () => {
    const hide = pages.attach(page('a'), tile());
    port.say('a', { type: 'loaded', version: 'v1' });
    hide();
    expect(port.last('show')).toMatchObject({ visible: false });
    pages.attach(page('a'), tile());
    expect(port.last('show')).toMatchObject({ visible: true });
    expect(port.of('open')).toHaveLength(1);
    expect(port.of('drop')).toEqual([]);
  });

  it('unloads the hidden page unused longest for a ninth', () => {
    const names = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'];
    const hide = new Map(names.map((name) => [name, pages.attach(page(name), tile())]));
    for (const name of names) port.say(name, { type: 'loaded', version: 'v1' });
    hide.get('b')!();
    hide.get('a')!();
    pages.attach(page('ninth'), tile());
    expect(port.of('drop')).toEqual([{ call: 'drop', panel: 'b', opened: 2 }]);
    expect(phase('b')).toEqual({ type: 'idle', why: 'unloaded' });
    expect(port.last('open')).toMatchObject({ panel: 'ninth' });
    // Shown again, it loads again, and the other hidden one makes room.
    pages.attach(page('b'), tile());
    expect(port.last('open')).toMatchObject({ panel: 'b' });
  });

  it('unloads none that is visible: the ninth waits for Load', () => {
    for (const name of ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h']) {
      pages.attach(page(name), tile());
      port.say(name, { type: 'loaded', version: 'v1' });
    }
    pages.attach(page('ninth'), tile());
    expect(phase('ninth')).toEqual({ type: 'idle', why: 'full' });
    expect(port.of('open', 'ninth')).toEqual([]);
    pages.load(page('ninth'));
    expect(port.of('open', 'ninth')).toHaveLength(1);
    expect(port.of('drop')).toEqual([]);
  });

  it('gives a place to a page when it loads, so that nine which waited for a host are eight', () => {
    const names = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j'];
    const loaded = () => names.filter((name) => phase(name).type === 'loaded');
    for (const name of names) pages.attach(page(name), tile())();
    expect(port.of('open')).toHaveLength(10);
    // They come in any order: those used last stay, and one that comes late gets no newer one's place.
    for (const name of [...names].reverse()) {
      port.say(name, { type: 'loading', version: 'v1' });
      if (phase(name).type === 'loading') port.say(name, { type: 'loaded', version: 'v1' });
    }
    expect(loaded()).toEqual(names.slice(2));
    expect(port.of('drop').map((call) => 'panel' in call && call.panel)).toEqual(['b', 'a']);
  });

  it('makes one that is visible wait for Load, and a hidden one go, when a page is allowed late', () => {
    const names = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'late'];
    const hide = new Map(names.map((name) => [name, pages.attach(page(name), tile())]));
    for (const name of names) port.say(name, name === 'late' ? { type: 'not_allowed' } : { type: 'loaded', version: 'v1' });
    port.say('late', { type: 'loading', version: 'v1' });
    expect(phase('late')).toEqual({ type: 'idle', why: 'full' });
    pages.load(page('late'));
    port.say('late', { type: 'waiting' });
    port.say('late', { type: 'loading', version: 'v1' });
    expect(phase('late').type).toBe('loading');
    expect(names.filter((name) => phase(name).type === 'loaded')).toHaveLength(8);
    // Once they can be, the ones over the limit are unloaded for the next.
    for (const name of ['c', 'a']) hide.get(name)!();
    pages.attach(page('next'), tile());
    port.say('next', { type: 'loading', version: 'v1' });
    expect(['c', 'a'].map((name) => phase(name))).toEqual(Array(2).fill({ type: 'idle', why: 'unloaded' }));
  });

  it.each<[string, () => void]>([
    ['loads', () => pages.load(page('ninth'))],
    ['reloads', () => { pages.load(page('ninth')); pages.reload(page('ninth')); }],
    ['allows', () => {
      port.say('ninth', { type: 'not_allowed' });
      pages.decide(page('ninth'), { type: 'approve', version: 'v1', changes: false });
    }],
  ])('keeps the place of a ninth the user %s, also through a crash and a wait for its host', (_what, ask) => {
    pages.attach(page('ninth'), tile());
    for (const name of ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h']) {
      pages.attach(page(name), tile());
      port.say(name, { type: 'loaded', version: 'v1' });
    }
    ask();
    for (const before of ['waiting', 'crashed', 'waiting'] as const) {
      port.say('ninth', { type: before });
      port.say('ninth', { type: 'loading', version: 'v1' });
      port.say('ninth', { type: 'loaded', version: 'v1' });
      expect(phase('ninth')).toEqual({ type: 'loaded' });
    }
    expect(port.of('drop')).toEqual([]);
  });

  it('makes room among the hidden ones for a page the user allows', () => {
    const names = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l'];
    for (const name of names) {
      pages.attach(page(name), tile())();
      port.say(name, { type: 'not_allowed' });
    }
    for (const name of names) {
      clock += 1;
      const hide = pages.attach(page(name), tile());
      pages.decide(page(name), { type: 'approve', version: 'v1', changes: false });
      port.say(name, { type: 'loading', version: 'v1' });
      port.say(name, { type: 'loaded', version: 'v1' });
      hide();
    }
    expect(names.filter((name) => phase(name).type === 'loaded')).toEqual(names.slice(4));
  });

  it('counts no page that waits for the user or failed', () => {
    for (const name of ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h']) {
      pages.attach(page(name), tile());
      port.say(name, name < 'e' ? { type: 'not_allowed' } : { type: 'failed', problem: PROBLEM });
    }
    pages.attach(page('ninth'), tile());
    expect(port.of('open', 'ninth')).toHaveLength(1);
  });
});

describe('a crash and a hang', () => {
  it('reloads once; a second crash within a minute waits, a later one reloads again', () => {
    pages.attach(page('a'), tile());
    port.say('a', { type: 'loaded', version: 'v1' });
    port.say('a', { type: 'crashed' });
    expect(port.of('reload')).toHaveLength(1);
    expect(port.last('show')).toMatchObject({ visible: false });
    port.say('a', { type: 'loaded', version: 'v1' });
    clock += 59_000;
    port.say('a', { type: 'crashed' });
    expect(port.of('reload')).toHaveLength(1);
    expect(phase('a')).toEqual({ type: 'crashed' });
    pages.reload(page('a'));
    port.say('a', { type: 'loaded', version: 'v1' });
    clock += 61_000;
    port.say('a', { type: 'crashed' });
    expect(port.of('reload')).toHaveLength(3);
  });

  it('says that a page hangs until it answers, reloads or stops', () => {
    pages.attach(page('a'), tile());
    port.say('a', { type: 'loaded', version: 'v1' });
    port.say('a', { type: 'hangs', hangs: true });
    expect(pages.view(page('a')).hangs).toBe(true);
    port.say('a', { type: 'hangs', hangs: false });
    expect(pages.view(page('a')).hangs).toBe(false);
    port.say('a', { type: 'hangs', hangs: true });
    pages.stop(page('a'));
    expect(pages.view(page('a')).hangs).toBe(false);
    expect(port.last('drop')).toMatchObject({ panel: 'a' });
    expect(phase('a')).toEqual({ type: 'idle', why: 'stopped' });
  });

  it('takes nothing from a page as it was opened before', () => {
    pages.attach(page('a'), tile());
    pages.stop(page('a'));
    port.say('a', { type: 'loaded', version: 'v1' });
    expect(phase('a')).toEqual({ type: 'idle', why: 'stopped' });
    pages.load(page('a'));
    port.say('a', { type: 'crashed' }, 1);
    expect(phase('a')).toEqual({ type: 'waiting' });
    expect(port.of('reload')).toEqual([]);
  });

  it('leaves a page the user stopped stopped when its tab is shown again', () => {
    const hide = pages.attach(page('a'), tile());
    pages.stop(page('a'));
    hide();
    pages.attach(page('a'), tile());
    expect(port.of('open')).toHaveLength(1);
  });
});

describe('the keyboard', () => {
  it('goes to a page only when asked, and only to one that is seen', () => {
    pages.attach(page('a'), tile());
    pages.focus(page('a'));
    expect(port.of('focus')).toEqual([]);
    port.say('a', { type: 'loaded', version: 'v1' });
    pages.reload(page('a'));
    port.say('a', { type: 'loaded', version: 'v1' });
    expect(port.of('focus')).toEqual([]);
    pages.focus(page('a'));
    expect(port.of('focus')).toHaveLength(1);
  });

  it('tells the tile that draws the page of a press and of leaving', () => {
    const [first, second] = [tile(), tile()];
    pages.attach(page('a'), first);
    pages.attach(page('a'), second);
    port.say('a', { type: 'pressed' });
    port.say('a', { type: 'left' });
    expect([first.onPress, first.onLeave, second.onPress, second.onLeave].map((heard) => heard.mock.calls.length)).toEqual([0, 0, 1, 1]);
  });
});

it('sends a decision once and says why it does not hold', () => {
  pages.attach(page('a'), tile());
  port.say('a', { type: 'not_allowed' });
  pages.decide(page('a'), { type: 'approve', version: 'v1', changes: false });
  expect(pages.view(page('a')).deciding).toBe(true);
  expect(port.last('decide')).toMatchObject({ decision: { type: 'approve', version: 'v1', changes: false } });
  port.say('a', { type: 'decided', problem: 'it changed' });
  expect(pages.view(page('a'))).toMatchObject({ deciding: false, problem: 'it changed' });
});

it('takes no failed call for a later opening or decision', async () => {
  const fail: ((cause: string) => void)[] = [];
  vi.spyOn(port, 'decide').mockImplementation(() => new Promise((_done, failed) => { fail.push(failed); }));
  const allow = () => pages.decide(page('a'), { type: 'approve', version: 'v1', changes: false });
  pages.attach(page('a'), tile());
  allow();
  pages.stop(page('a'));
  pages.load(page('a'));
  allow();
  allow();
  for (const [at, deciding] of [[0, true], [1, true], [2, false]] as const) {
    fail[at]!('no');
    await Promise.resolve();
    await Promise.resolve();
    expect(pages.view(page('a'))).toMatchObject({ deciding, problem: deciding ? null : 'no' });
  }
});

it('revokes a page that is not open without starting it, and hears what came of it', () => {
  pages.attach(page('a'), tile());
  port.say('a', { type: 'loaded', version: 'v1' });
  pages.stop(page('a'));
  pages.decide(page('a'), { type: 'revoke' });
  expect([port.of('open'), port.of('decide')].map((calls) => calls.length)).toEqual([1, 1]);
  port.say('a', { type: 'decided', problem: 'the host is away' });
  expect(pages.view(page('a'))).toMatchObject({ deciding: false, problem: 'the host is away', phase: { type: 'idle', why: 'stopped' } });
  // A page to be allowed is opened for it.
  pages.decide(page('a'), { type: 'approve', version: 'v1', changes: false });
  expect(port.of('open')).toHaveLength(2);
});

it('starts anew with no message of the time before', () => {
  const { a, view } = { a: page('a'), view: () => pages.view(page('a')) };
  const clean = { deciding: false, problem: null, cleared: false, notCleared: null };
  pages.attach(a, tile());
  // Stopped before the answer came, it can be allowed again, and the late answer says nothing.
  port.say('a', { type: 'not_allowed' });
  pages.decide(a, { type: 'approve', version: 'v1', changes: false });
  pages.stop(a);
  pages.load(a);
  expect(view()).toMatchObject(clean);
  port.say('a', { type: 'decided', problem: 'late' });
  expect(view()).toMatchObject(clean);
  // A refusal is over once the page is loaded.
  pages.decide(a, { type: 'approve', version: 'v1', changes: false });
  port.say('a', { type: 'decided', problem: 'it changed' });
  port.say('a', { type: 'loading', version: 'v2' });
  port.say('a', { type: 'loaded', version: 'v2' });
  expect(view()).toMatchObject(clean);
  // "Cleared" stays through the load the clear itself starts, and goes with the next.
  pages.clearData(a);
  port.say('a', { type: 'cleared' });
  port.say('a', { type: 'loading', version: 'v2' });
  port.say('a', { type: 'loaded', version: 'v2' });
  expect(view().cleared).toBe(true);
  pages.reload(a);
  expect(view()).toMatchObject(clean);
});

it('keeps the last 200 console lines, and none of the view before', () => {
  pages.attach(page('a'), tile());
  port.say('a', { type: 'loading', version: 'v1' });
  for (let at = 0; at < 205; at += 1) port.say('a', { type: 'console', line: { level: 'log', text: String(at), source: null, line: null } });
  const { lines } = pages.view(page('a'));
  expect([lines.length, lines[0]?.text]).toEqual([200, '5']);
  port.say('a', { type: 'loading', version: 'v2' });
  expect(pages.view(page('a')).lines).toEqual([]);
});
