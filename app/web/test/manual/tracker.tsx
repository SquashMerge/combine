/**
 * Draws the rail with the Tracker in a real layout engine. `tracker.html` checks what jsdom can't show:
 * that an item that arrives, changes or goes leaves the row under the pointer and the one with the focus
 * where they are, that a list too long scrolls inside its 40% with Settings in sight, and that the rows of
 * the spaces don't move. `tracker.html?scene=many` and the other names in `SCENES` draw one state to look
 * at, with `&light` in the light theme and `&width=420` for the rail's width. `&press=All|Item 1` presses
 * what has that text, in turn, so that `&press=All` shows all spaces and a title the popup. `&tile` draws
 * the scene in a tile instead, of that width, with `&filter=agent` and the like.
 * `?live=done` and the other names in `LIVE` answer a press as a daemon does, for a real mouse:
 * `window.live` has what was sent and opened. `?app=beside`, `far` and `tabs` draw the whole app with the
 * Tracker in a tile beside others; `window.live.log` has the layout changes and the presses that reached
 * another tile. All items are made up.
 */
import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import { defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { HostView, TrackerItem } from '../../src/model/hosts';
import type { DecimalU64 } from '../../src/model/ids';
import type { LayoutNode } from '../../src/model/layout';
import { resolveLook } from '../../src/model/look';
import { ACTIVE_TERMINAL_TAB, TRACKER_TAB } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { SpaceRail } from '../../src/shell/SpaceRail';
import { trackerView } from '../../src/model/tracker';
import { TrackerHarness } from '../support/trackerHarness';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot, oneTab } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, agent, space, terminal } from '../support/snapshots';
import { AGENT, MINUTE, NOW, OWNER, WIDGETS, answerOf, item, question, startOf, trackerHost } from '../support/trackerItems';

const QUERY = new URLSearchParams(location.search);
const LONG = 'Decide whether the retry change goes in before the release, or waits until the loader tests that fail now and then have been split and run twenty times';
const PULL = [{ url: 'https://github.com/example/widgets/pull/412' }];
const DETAIL = 'The retry now waits **twice as long**, up to a minute.\n\n- `loader.ts` has the change\n- the tests pass\n\n[The run](https://example.com/run) has the numbers.';
const claude = { ...OWNER, app: 'Claude' };
const TERMINALS = [
  terminal(AGENT, 'Claude', 'claude', 'running', agent('idle')),
  terminal('term-9', 'build', 'make watch', 'running'),
];
const SPACES = [space(HOST_A, WIDGETS, TERMINALS), ...['gadgets', 'site', 'tools'].map((name) => space(HOST_A, `/src/${name}`))];

const ONE = [item(1, { title: 'Review the retry change before I merge', links: PULL, owner: claude, detail: DETAIL })];
/** As long as a detail can be: 2,000 bytes. */
const WHOLE = Array.from({ length: 12 }, (_, n) => `**Option ${n + 1}.** The retry waits twice as long each time, up to a minute, and then gives up with the last error. It costs one more setting, and the loader tests take longer.`).join('\n\n').slice(0, 2000);
const sent = { agent: { terminal: AGENT, app: 'Claude' } };
const todo = (id: number, patch: Partial<TrackerItem> = {}) => item(id, { status: 'todo', title: `Split the loader tests, part ${id}`, owner: claude, ...patch });
const MANY = [
  ...ONE,
  ...Array.from({ length: 6 }, (_, n) => item(n + 2, { title: `Pick a name for setting ${n + 1}`, owner: claude, checkedMs: NOW - (n + 1) * 40 * MINUTE })),
  todo(20), todo(21),
  item(30, { status: 'in_progress', owner: claude }), item(31, { status: 'blocked', owner: claude }),
  item(32, { status: 'done', doneBy: 'user', owner: claude }),
];
const SCENES: Record<string, { items: TrackerItem[]; patch?: Partial<HostView>; hosts?: boolean; open?: string[]; fail?: string }> = {
  empty: { items: [] },
  questions: {
    items: MANY.slice(0, 2),
    patch: {
      questions: [
        question(1, { text: 'Should the retry change go in before the release, or wait for the loader tests?', agent: claude }),
        question(2, { panel: 'plan', title: null, text: LONG.repeat(2), agent: claude, askedMs: NOW - 3 * MINUTE }),
      ],
      questionsTotal: 2,
    },
  },
  one: { items: ONE },
  answer: { items: [
    item(1, { title: 'Decide how the retry change should end', owner: claude, detail: WHOLE, links: PULL }),
    item(2, { title: LONG, owner: claude, detail: WHOLE, links: [...PULL, { panel: { id: 'plan', title: 'Retry plan' } }, { file: 'docs/retry.md' }] }),
    item(3, { title: 'Pick a name', owner: claude }),
  ] },
  answerOff: { items: [item(1, { title: 'Decide how the retry change should end', owner: { ...claude, presence: 'gone' }, detail: WHOLE })] },
  answered: { items: [
    item(1, { title: 'Held', owner: claude, answer: answerOf('queued', 'Take option 3.\nAnd say so in the notes.', { ...sent, hold: 'blocked' }) }),
    item(2, { title: 'Unsure', owner: claude, answer: answerOf('unsure', 'Take option 3.\nAnd say so in the notes.', sent) }),
    item(3, { title: 'Sent', status: 'in_progress', owner: claude, answer: answerOf('sent', 'Take option 3.\nAnd say so in the notes.', sent) }),
  ], open: ['In progress'] },
  asked: { items: [], patch: { questions: [question(1, { text: `Which one?\n\n${WHOLE}`, agent: claude, cut: true })], questionsTotal: 1 } },
  elsewhere: { items: ONE.map((each) => ({ ...each, space: '/src/gadgets' })) },
  spread: { items: [
    ...MANY, ...['gadgets', 'site'].map((name, n) => item(50 + n, { title: `Say how the ${name} page should look`, space: `/src/${name}`, owner: claude })),
  ], hosts: true },
  many: { items: MANY },
  links: {
    items: [
      item(1, { title: 'Read the retry plan before I start', owner: claude, links: [...PULL, { panel: { id: 'plan', title: 'Retry plan' } }, { file: 'docs/retry.md' }] }),
      todo(2, { links: [{ file: `docs/${'a-long-folder/'.repeat(6)}plan.md` }, { panel: { id: 'p', title: LONG } }] }),
      todo(3, { space: '/src/removed', links: [...PULL, { file: 'docs/plan.md' }] }),
    ],
  },
  hosts: { items: MANY.slice(0, 2), hosts: true },
  long: { items: [item(1, { title: LONG, owner: claude, links: [...PULL, { url: `https://${'long-'.repeat(11)}name.example.com/a` }] }), todo(2, { title: 'x'.repeat(120) })] },
  gone: { items: [
    todo(1, { owner: { ...claude, presence: 'gone' } }), todo(2, { owner: { ...claude, presence: 'other_program' } }),
    todo(3, { owner: null, space: '/src/removed' }),
  ] },
  start: { items: [
    todo(1), todo(2, { start: startOf({}, { hold: 'blocked', agent: { terminal: AGENT, app: 'Claude' } }) }),
    todo(3, { start: startOf({ messages: [{ from: 'user', text: 'Start', atMs: NOW, queuedMs: NOW, delivery: 'unsure' }] }, { agent: { terminal: AGENT, app: 'Claude' } }) }),
  ] },
  refused: { items: [todo(1)], fail: 'Claude is waiting for an answer in its terminal' },
  offline: { items: [...ONE, todo(2), todo(3, { start: startOf({}, { hold: 'blocked', agent: { terminal: AGENT, app: 'Claude' } }) })],
    patch: { connection: { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } } },
  unsent: { items: MANY.slice(0, 2), patch: { trackerUnsent: true } },
  never: { items: [], patch: { trackerUnsent: true } },
  postponed: {
    items: [...ONE, item(2, { title: 'Renew the certificate', owner: claude, postponedUntilMs: NOW + 26 * 60 * MINUTE }), todo(3, { postponedUntilMs: NOW + 90 * MINUTE })],
    open: ['Postponed'],
  },
  done: { items: [item(1, { status: 'done', doneBy: 'user', owner: claude }), item(2, { status: 'done', doneBy: 'agent', owner: claude })], open: ['Done'] },
};

const [boxWidth, boxHeight] = QUERY.get('box')?.split('x').map(Number) ?? [];
const BOX = boxWidth === undefined || boxHeight === undefined ? undefined : { left: 300, top: 40, width: boxWidth, height: boxHeight };

const root = createRoot(document.getElementById('root')!);
const actions = new MemoryTerminalActionPort();
const pages = new MemoryOpenUrlPort();
const hostsPort = new MemoryHostsPort({ revision: '0' as never, config: { path: '/cfg/hosts.json', error: null }, hosts: [] });
const none = () => {};
const noPanel = async () => "The panel \"Retry plan\" isn't there any more";

let port: Pick<MemoryTerminalActionPort, 'actOnItem' | 'answerQuestion'> = actions;
/** Stands still, but for the `postpone` scene, where an item comes due while one looks. */
let clock = () => NOW;
let select: (key: { path: string }) => void = none;
let open: { openUrl: (url: string) => Promise<void | false> } = pages;

function draw(items: TrackerItem[], patch: Partial<HostView> = {}, more = false): void {
  const hosts = [trackerHost(items, { spaces: SPACES, ...patch })];
  if (more) hosts.push({ ...trackerHost([item(1, { title: 'Say which release this goes in', owner: claude })]), name: 'studio', hostId: HOST_B });
  flushSync(() => root.render(
    <TrackerHarness
      key="rail" in="rail" box={BOX} hosts={hosts} port={port} openUrlPort={open} onShowLink={noPanel} now={clock}
      rail={(section, view, asked) => (
        <div className="shell">
          <SpaceRail
            snapshot={{ revision: '1' as never, config: { path: '/cfg/hosts.json', error: null }, hosts }}
            selected={SPACES[0]!.key} port={hostsPort} onSelect={select} onSelectTerminal={none} onToggleAllSpaces={none} onOpenSettings={none}
            waitingIn={view.waitingIn} onShowWaiting={asked} tracker={section}
          />
        </div>
      )}
    />,
  ));
}

/** The same items in a tile of the size given. */
function drawTile(items: TrackerItem[], width: number, height: number, filter: 'all' | 'space' | 'agent' = 'all', patch: Partial<HostView> = {}): void {
  const hosts = [trackerHost(items, { spaces: SPACES, ...patch })];
  flushSync(() => root.render(
    <div className="tile" style={{ width, height }}>
      <div className="tile-body">
        <TrackerHarness key={filter} in="tile" hosts={hosts} selected={TERMINALS[0]!} port={port} openUrlPort={open} onShowLink={noPanel} filter={filter} />
      </div>
    </div>,
  ));
}

const settle = () => new Promise<void>((done) => { setTimeout(done, 150); });
const button = (name: string): HTMLElement => [...document.querySelectorAll<HTMLElement>('.tracker-body button, .tracker button')].find((one) => one.textContent!.startsWith(name) || one.textContent!.includes(` (`) && one.textContent!.includes(name))!;
const row = (title: string) => button(title).closest('li')!;
const y = (element: Element) => Math.round(element.getBoundingClientRect().top * 10) / 10;
const body = () => document.querySelector<HTMLElement>('.tracker-body')!;
const over = (element: Element) => element.dispatchEvent(new PointerEvent('pointerover', { bubbles: true }));
const rail = () => document.querySelector('nav')!;
const slot = () => document.querySelector<HTMLElement>('.tracker-place')!;
/** The pointer goes from the list out of the rail. */
const leave = () => {
  document.querySelector('.tracker-body')?.dispatchEvent(new PointerEvent('pointerleave'));
  rail().dispatchEvent(new PointerEvent('pointerleave'));
};

async function checks(): Promise<void> {
  const results: { name: string; pass: boolean; measured: unknown }[] = [];
  const same = (name: string, was: number, is: number) => results.push({ name, pass: Math.abs(was - is) < 0.6, measured: { was, is } });
  const add = (name: string, pass: boolean, measured: unknown) => results.push({ name, pass, measured });
  const plain = (id: number, patch: Partial<TrackerItem> = {}) => item(id, { title: `Item ${id}`, owner: claude, ...patch });
  const base = [plain(1), plain(2), plain(10, { status: 'todo' })];

  draw([]);
  const spaceRow = document.querySelector('.space-button')!;
  const spaceAt = y(spaceRow);
  draw(base);
  same('the first items move no space row', spaceAt, y(spaceRow));

  for (const [name, target] of [['above', 'Item 1'], ['in the middle', 'Item 2'], ['below', 'Item 10']] as const) {
    draw([]); draw(base);
    over(button(target));
    const at = y(row(target));
    draw([...base, plain(3)]);
    same(`an item that arrives, pointer on the row ${name}`, at, y(row(target)));
    if (target !== 'Item 1') {
      draw([...base.slice(1), plain(3)]);
      same(`and one that goes above it, pointer on the row ${name}`, at, y(row(target)));
    }
    leave();
    await settle();
    add(`the section has its own height after the pointer left (${name})`, slot().style.height === '' && body().style.paddingTop === '', [slot().style.cssText, body().style.cssText]);
  }

  draw([]); draw(base);
  button('Item 10').focus();
  const focusedAt = y(row('Item 10'));
  draw([...base, plain(3), plain(4)]);
  same('items that arrive over the row with the focus', focusedAt, y(row('Item 10')));
  (document.activeElement as HTMLElement).blur();
  await settle();
  add('the section has its own height after the focus left', slot().style.height === '', slot().style.cssText);

  // The pointer or the focus on a row of the spaces, which a taller section would cover.
  const top = () => slot().getBoundingClientRect().top;
  draw([]); draw([plain(1)]);
  over(spaceRow);
  const topAt = top();
  draw([plain(1), plain(2), plain(3)]);
  same('items that arrive, pointer on a space', topAt, top());
  add('the number changes at once', document.querySelector('.tracker-count')!.textContent!.startsWith('3'), document.querySelector('.tracker-count')!.textContent);
  draw([]);
  same('items that go, pointer on a space', topAt, top());
  leave();
  await settle();
  add('the height it needs once the pointer has left the rail', slot().style.height === '' && top() !== topAt, [topAt, top()]);
  draw([plain(1)]);
  (spaceRow as HTMLElement).focus();
  const focusTop = top();
  draw([plain(1), plain(2), plain(3)]);
  same('items that arrive, focus on a space', focusTop, top());
  (spaceRow as HTMLElement).blur();
  await settle();
  add('the height it needs once the focus has left the rail', top() < focusTop - 20, [focusTop, top()]);

  const crowded = Array.from({ length: 24 }, (_, n) => space(HOST_A, `/src/space-${n}`));
  draw([], { spaces: crowded });
  over(document.querySelector('.space-button')!);
  draw(base, { spaces: crowded });
  add('the first items, pointer on a space and no room free: not yet', slot().offsetHeight === 0, slot().offsetHeight);
  leave();
  await settle();
  add('and once it has left', slot().offsetHeight > 100, slot().offsetHeight);
  // One space only: with all of them, a window some 740px high or less has no room to spare.
  const one = { spaces: SPACES.slice(0, 1) };
  draw([], one);
  over(document.querySelector('.space-button')!);
  draw(base, one);
  add('the first items with room free: at once', slot().offsetHeight > 100, slot().offsetHeight);
  leave();
  await settle();

  const long = Array.from({ length: 30 }, (_, n) => plain(n + 1));
  draw([]); draw(long);
  const section = document.querySelector('.tracker')!;
  add('at most 40% of the rail', section.clientHeight <= rail().clientHeight * 0.4 + 1 && body().scrollHeight > body().clientHeight, [section.clientHeight, rail().clientHeight]);
  const settings = document.querySelector('.rail-settings')!.getBoundingClientRect();
  add('Settings stays in sight', settings.bottom <= innerHeight, settings.bottom);
  const heights = [...document.querySelectorAll('.tracker li')].map((each) => Math.round(each.getBoundingClientRect().height));
  draw([plain(1), plain(2, { title: LONG }), plain(3, { title: 'x'.repeat(300) })]);
  const cut = [...document.querySelectorAll('.tracker li')].map((each) => Math.round(each.getBoundingClientRect().height));
  add('a row is one line, however long its title', new Set([...heights, ...cut]).size === 1, [...new Set([...heights, ...cut])]);
  add('no sideways scroll for a long title', body().scrollWidth <= body().clientWidth, [body().scrollWidth, body().clientWidth]);

  // The row under the pointer goes, and then one above it: what is in sight stays.
  draw([]); draw(long);
  body().scrollTop = 200;
  over(button('Item 15'));
  draw(long.filter((each) => each.title !== 'Item 15'));
  const next = y(row('Item 16'));
  draw(long.filter((each) => each.title !== 'Item 15' && each.title !== 'Item 1'));
  same('the row pointed at goes, then one above', next, y(row('Item 16')));
  leave();

  // The popup is over the rail, and what is opened keeps its place there.
  draw([]); draw(long);
  body().scrollTop = 200;
  const was = y(row('Item 15'));
  button('Item 15').click();
  await settle();
  add('a press on a row opens its popup', document.querySelector('.tracker-popup h2')?.textContent === 'Item 15', document.querySelector('.tracker-popup')?.textContent);
  same('and moves nothing under it', was, y(row('Item 15')));
  document.querySelector<HTMLElement>('.tracker-popup [aria-label="Close"]')!.click();
  await settle();
  add('and closed it gives the focus back', document.activeElement === button('Item 15'), document.activeElement?.textContent);
  (document.activeElement as HTMLElement).blur();

  const both = [...long, plain(40, { status: 'todo' })];
  draw([]);
  drawTile(both, 360, 300);
  const top0 = y(document.querySelector('.tracker-filter')!);
  add('in a tile the list scrolls', body().scrollHeight > body().clientHeight && document.querySelector('.tile-body')!.scrollHeight <= document.querySelector('.tile-body')!.clientHeight, [body().scrollHeight, body().clientHeight]);
  body().scrollTop = 200;
  same('and the filter over it stays', top0, y(document.querySelector('.tracker-filter')!));
  over(row('Item 8').querySelector('.tracker-actions')!);
  const eighth = y(row('Item 8'));
  drawTile(both.slice(2), 360, 300);
  same('in a tile, items that go above the row under the pointer', eighth, y(row('Item 8')));
  drawTile(both, 360, 300);
  same('and that come back', eighth, y(row('Item 8')));
  body().dispatchEvent(new PointerEvent('pointerleave'));
  drawTile(both, 360, 300, 'space');
  add('another filter starts at the top', body().scrollTop === 0 && body().style.paddingTop === '', [body().scrollTop, body().style.cssText]);
  add('no sideways scroll in a tile', body().scrollWidth <= body().clientWidth, [body().scrollWidth, body().clientWidth]);
  drawTile(long, 360, 300);
  body().scrollTop = 0;
  const third = y(row('Item 3'));
  over(row('Item 3').querySelector('.tracker-actions')!);
  row('Item 3').querySelector<HTMLElement>('[data-act="done"]')!.click();
  await settle();
  drawTile([...long.filter((each) => each.title !== 'Item 3'), plain(3, { status: 'done', doneBy: 'user' })], 360, 300);
  same('after a press on Done the next row is where it was', third, y(row('Item 4')));
  root.render(null);
  await settle();
  draw(long);

  add('no sideways scroll', body().scrollWidth <= body().clientWidth, [body().scrollWidth, body().clientWidth]);
  const failed = results.filter(({ pass }) => !pass).length;
  document.getElementById('result')!.textContent = `${failed === 0 ? 'PASS' : 'FAIL'} ${results.length - failed}/${results.length}\n${JSON.stringify(results, null, 1)}`;
}

async function scene(name: string): Promise<void> {
  document.getElementById('result')!.hidden = true;
  if (QUERY.has('light')) applyLookToRoot(document.documentElement, resolveLook({
    settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
  }));
  const chosen = SCENES[name]!;
  const width = QUERY.get('width');
  if (QUERY.has('tile')) {
    drawTile(chosen.items, Number(width ?? 420), innerHeight, (QUERY.get('filter') ?? 'all') as 'all', chosen.patch);
  } else draw(chosen.items, chosen.patch, chosen.hosts);
  if (!QUERY.has('tile') && width !== null) document.querySelector<HTMLElement>('nav')!.style.cssText = `flex-basis: ${width}px; width: ${width}px`;
  for (const title of chosen.open ?? []) button(title).click();
  if (chosen.fail !== undefined) {
    actions.fail(chosen.fail);
    // From the popup in the rail; closed, so that the row shows it.
    if (!QUERY.has('tile')) button(chosen.items[0]!.title).click();
    await settle();
    document.querySelector<HTMLElement>('[data-act="start"]')!.click();
    await settle();
    document.querySelector<HTMLElement>('.tracker-popup [aria-label="Close"]')?.click();
  }
  for (const text of QUERY.get('press')?.split('|') ?? []) {
    await settle();
    [...document.querySelectorAll<HTMLElement>('.tracker-popup button, .tracker-place button, .tracker-tile button, .space-waiting')]
      .find((one) => one.textContent!.startsWith(text) || one.title.startsWith(text))!.click();
  }
  // `&then=gone` and `&then=away`: what becomes of the item while its popup is open.
  await settle();
  // `&type=…` writes an answer, and `&box=360x400` gives the popup that size.
  const field = document.querySelector<HTMLTextAreaElement>('.tracker-answer textarea');
  const typed = QUERY.get('type');
  if (field !== null && typed !== null) {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, typed);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  }
  if (QUERY.get('then') === 'gone') draw([], {}, chosen.hosts);
  if (QUERY.get('then') === 'away') draw(chosen.items, { ...chosen.patch, connection: { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } }, chosen.hosts);
  await settle();
}

const few = (count: number, patch: Partial<TrackerItem> = {}) => Array.from({ length: count }, (_, n) => item(n + 1, { owner: claude, ...patch }));
const LIVE: Record<string, TrackerItem[]> = {
  done: few(12),
  postpone: few(3),
  three: few(3),
  start: [todo(1), todo(2)],
  late: few(12),
  lateThree: few(3),
  sent: [todo(1, { start: startOf({}, { hold: 'blocked', agent: { terminal: AGENT, app: 'Claude' } }) }), todo(2)],
  detail: few(12, { detail: Array.from({ length: 8 }, (_, n) => `[Page ${n}](https://a.example/${n})`).join('\n\n') }),
};

/** Items a press changes some 20 ms later, as with a daemon of this machine. */
function live(name: string): void {
  let items = LIVE[name]!;
  const log: string[] = [];
  const set = (next: TrackerItem[]) => { items = next; draw(items); };
  document.getElementById('result')!.hidden = true;
  select = ({ path }) => { log.push(`rail:${path}`); };
  if (name === 'postpone') {
    const from = Date.now();
    clock = () => NOW + Date.now() - from;
  }
  open = { openUrl: async (url) => { log.push(`url:${url}`); } };
  port = {
    answerQuestion: async () => {},
    actOnItem: (_host, id, action) => {
      log.push(action.type === 'postpone' ? `postpone:${id}:${Math.round((action.until_ms - clock()) / 1000)}` : `${action.type}:${id}`);
      // An answer over a slow line, and a refusal.
      if (name.startsWith('late')) return new Promise((_, refuse) => { setTimeout(() => refuse(new Error('No reply from the host within 30 s, so nothing says whether it was done')), 700); });
      return new Promise((answer) => setTimeout(() => {
        set(items.map((each) => {
          if (each.id !== id) return each;
          if (action.type === 'done') return { ...each, status: 'done', doneBy: 'user', statusMs: NOW };
          if (action.type === 'reopen') return { ...each, status: 'waiting_on_operator', doneBy: null, statusMs: NOW + 1 };
          if (action.type === 'postpone') return { ...each, postponedUntilMs: action.until_ms };
          if (action.type === 'bring_back') return { ...each, postponedUntilMs: null };
          const starts = action.type === 'start' || action.type === 'start_again';
          return {
            ...each,
            start: starts ? startOf({}, { hold: 'blocked', agent: { terminal: AGENT, app: 'Claude' } }) : null,
            startPress: starts ? '1' as DecimalU64 : null,
          };
        }));
        answer();
      }, 20));
    },
  };
  (window as unknown as { live: unknown }).live = { log, set, item, all: () => items };
  set(items);
}

const BUILD_HERE = terminal('term-1', 'build', 'make', 'running');
const OTHER_SPACE = space(HOST_A, '/src/other', [terminal('term-5', 'other', 'sh', 'running')]);
const APPS: Record<string, { root: LayoutNode; focused: string }> = (() => {
  const tile = (id: string, ...panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
  const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });
  const beside = split(tile('t1', ACTIVE_TERMINAL_TAB), tile('t2', TRACKER_TAB));
  return {
    beside: { root: beside, focused: 't1' },
    far: { root: split(beside, tile('t3', 'notes')), focused: 't3' },
    tabs: { root: tile('t1', TRACKER_TAB, ACTIVE_TERMINAL_TAB), focused: 't1' },
  };
})();

/** The whole app with the Tracker in a tile. A layout change is only noted, not made. */
function app(name: string): void {
  const { root: tree, focused } = APPS[name]!;
  const log: string[] = [];
  document.getElementById('result')!.hidden = true;
  const spaces = [space(HOST_A, WIDGETS, [...TERMINALS, BUILD_HERE]), OTHER_SPACE];
  const at = (id: string, path: string) => ({ terminal: id as never, app: 'Claude', presence: 'here' as const, space: path });
  const by = (id: number, title: string, { space: path, ...owner }: ReturnType<typeof at>) => item(id, { title, space: path, owner });
  const tracker = [by(1, 'From build', at('term-1', WIDGETS)), by(2, 'From other', at('term-5', OTHER_SPACE.key.path))];
  const layout = new MemoryLayoutPort();
  layout.onWatch = (host, path, request) => setTimeout(() => layout.push(host, {
    ...defaultLayoutSnapshot(path), ...(path === WIDGETS ? { tabs: oneTab(tree) } : {}),
  }, request), 10);
  const mutate = layout.mutateLayout.bind(layout);
  layout.mutateLayout = (...sent) => { log.push(`mutate:${sent[3].map(({ op }) => op).join('+')}`); return mutate(...sent); };
  const state = {
    ...defaultClientState(), lastSpace: { spaceId: WIDGETS, selectedAtMs: '5' as never },
    spaces: { [WIDGETS]: { ...emptySpaceState(WIDGETS), focusedTile: focused, activeTerminal: AGENT } },
  };
  for (const type of ['mousedown', 'click', 'dblclick']) {
    document.addEventListener(type, ({ target }) => {
      const tile = (target as Element).closest('.tile');
      if (tile !== null && (target as Element).closest('.tracker-tile') === null) log.push(`${type}:${tile.getAttribute('data-tile-id')}`);
    }, true);
  }
  (window as unknown as { live: unknown }).live = { log };
  root.render(
    <App
      port={new MemoryHostsPort({ revision: '1' as never, config: { path: '/cfg/hosts.json', error: null }, hosts: [trackerHost(tracker, { spaces })] })}
      clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, state]]))}
      layoutPort={layout} terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory}
      terminalActionPort={actions} openUrlPort={pages} panelPort={new MemoryPanelPort()} now={() => NOW}
    />,
  );
}

const wanted = QUERY.get('scene');
const whole = QUERY.get('app');
const moving = QUERY.get('live');
if (whole !== null) app(whole);
else if (moving !== null) live(moving);
else void (wanted === null ? checks() : scene(wanted));
