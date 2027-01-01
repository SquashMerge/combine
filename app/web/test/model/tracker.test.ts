import { describe, expect, it } from 'vitest';
import { type HostView, type ItemStatus, type Question, type TrackerItem, parseHostsSnapshot } from '../../src/model/hosts';
import type { DecimalU64, TermId } from '../../src/model/ids';
import type { HoldReason, PanelRequest, PanelThread, ThreadMessage } from '../../src/model/panelThreads';
import { type TrackerRow, filterTracker, isQuestion, itemRows, linkView, trackerView, waitingText } from '../../src/model/tracker';
import { spaceKeyId } from '../../src/model/space';
import { HOST_A, HOST_B, agent, host, loadFixtureSnapshot, space, terminal } from '../support/snapshots';

const MINUTE = 60_000;
const NOW = 1_000 * MINUTE;
const BACKEND = { id: 'herdr-core', instance: 'core-a' };
const DROPPED = { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } as const;
const T8 = 'hc:t8' as TermId;
const HERE = { terminal: T8, app: 'codex', presence: 'here' } as const;

function item(id: string, patch: Partial<TrackerItem> = {}): TrackerItem {
  return {
    id: id as DecimalU64,
    space: '/src/widgets',
    title: `Item ${id}`,
    status: 'todo',
    detail: null,
    links: [],
    owner: HERE,
    writtenMs: NOW - 120 * MINUTE,
    checkedMs: NOW - 12 * MINUTE,
    statusMs: NOW - 120 * MINUTE,
    wait: null,
    doneBy: null,
    postponedUntilMs: null,
    start: null,
    answer: null,
    answerTo: null,
    startPress: null,
    answerPress: null,
    ...patch,
  };
}

const idle = terminal(T8, 'codex', 'codex', 'running', agent('idle'));

/** A connected host whose space `/src/widgets` has the terminals given, and `/src/other` none. */
function hostWith(items: TrackerItem[], terminals = [idle], patch: Partial<HostView> = {}): HostView {
  const spaces = [space(HOST_A, '/src/widgets', terminals), space(HOST_A, '/src/other')];
  return { ...host('mini', HOST_A, { kind: 'connected' }, spaces, BACKEND), tracker: items, ...patch };
}

function rowIn(view: HostView, nowMs = NOW): TrackerRow {
  const row = itemRows(trackerView([view], nowMs).groups[0]?.rows ?? [])[0];
  if (row === undefined) throw new Error('no row');
  return row;
}

describe('the list is read', () => {
  const snapshotWith = (tracker: unknown) => {
    const json = JSON.parse(JSON.stringify(loadFixtureSnapshot()));
    json.hosts[0].tracker = tracker;
    return parseHostsSnapshot(json).hosts[0];
  };
  const fixtureItems = (): any[] => JSON.parse(JSON.stringify(loadFixtureSnapshot().hosts[0]?.tracker));

  it('takes a host without one as having no items', () => {
    expect(snapshotWith(undefined)?.tracker).toEqual([]);
    expect(snapshotWith('later')?.tracker).toEqual([]);
    expect(trackerView([host('mini', HOST_A, { kind: 'connected' })], NOW)).toMatchObject({ unsent: [], waiting: 0, waitingIn: new Map(), groups: [] });
  });

  it('names the hosts whose newest list was too large, and keeps the last one', () => {
    expect(loadFixtureSnapshot().hosts.map(({ trackerUnsent }) => trackerUnsent)).toContain(true);
    const [mini, studio] = [hostWith([item('1')], undefined, { trackerUnsent: true }), { ...hostWith([]), name: 'studio', hostId: HOST_B }];
    const view = trackerView([mini, { ...studio, trackerUnsent: true }], NOW);
    expect(view.unsent).toEqual([
      { hostId: HOST_A, text: "The newest list of mini couldn't be sent, so what shows may be old." },
      { hostId: HOST_B, text: "The list of studio couldn't be sent." },
    ]);
    // Nothing can be done with an old one, only looked at.
    const off = "The newest list couldn't be sent, so this may be old";
    expect(view.groups[0]?.rows[0]).toMatchObject({ session: null, actionsOff: off, offline: null, start: { off }, place: { kind: 'terminal' } });
    expect(trackerView([studio], NOW).unsent).toEqual([]);
  });

  it.each<[string, (bad: any) => unknown]>([
    ['an unknown status', (bad) => (bad.status = 'later')],
    ['a number for its ID', (bad) => (bad.id = 41)],
    ['no title', (bad) => delete bad.title],
    ['a link of a kind not known', (bad) => (bad.links = [{ folder: 'docs' }])],
    ['a link to a panel with no ID', (bad) => (bad.links = [{ panel: { title: 'Plan' } }])],
    ['an unknown presence', (bad) => (bad.owner.presence = 'asleep')],
    ['a time that is none', (bad) => (bad.statusMs = '1')],
    ['a number for its wait', (bad) => (bad.wait = 43)],
    ['no word of a wait', (bad) => delete bad.wait],
    ['an unknown doer', (bad) => (bad.doneBy = 'nobody')],
    ['a thread that can not be read', (bad) => (bad.start.requests[0].phase = 'asleep')],
    ['no word of an answer', (bad) => delete bad.answer],
    ['an answer that can not be read', (bad) => (bad.answer = { ...bad.start, hold: 'asleep' })],
  ])('leaves out an item with %s, and keeps the others and the host', (_, spoil) => {
    const items = fixtureItems();
    spoil(items[1]);
    const read = snapshotWith(items);
    expect(read?.tracker?.map(({ title }) => title)).toEqual(['Review the retry change before I merge', 'Pick a name', 'Renew the certificate']);
    expect(read?.spaces).toHaveLength(1);
  });

  it.each(['soon', -1, 8_640_000_000_000_001, Number.MAX_VALUE])('keeps an item whose postponement is %s, as one with none', (odd) => {
    const items = fixtureItems();
    items[1].postponedUntilMs = odd;
    const read = snapshotWith(items);
    expect(read?.tracker).toHaveLength(items.length);
    expect(read?.tracker?.[1]?.postponedUntilMs).toBeNull();
  });
});

describe('waiting comes first', () => {
  const at = (id: string, status: ItemStatus, minutes: number) =>
    item(id, { status, statusMs: NOW - minutes * MINUTE, doneBy: status === 'done' ? 'user' : null });
  // Host B is listed first, so the order of hosts isn't that of their IDs or names.
  const hosts = [
    { ...hostWith([]), name: 'zeta', hostId: HOST_B, spaces: [], tracker: [at('3', 'todo', 5), at('9', 'waiting_on_operator', 1)] },
    hostWith([
      at('10', 'todo', 5),
      at('4', 'todo', 5),
      at('5', 'todo', 30),
      at('6', 'done', 90),
      at('7', 'in_progress', 90),
      at('8', 'waiting_on_operator', 2),
      at('2', 'todo', 1),
    ]),
  ];
  const view = trackerView(hosts, NOW);

  it('puts groups in order, and in one the longest in its status first, then by host and ID', () => {
    const shown = view.groups.map(({ label, rows }) => [label, itemRows(rows).map((row) => row.item.id)]);
    expect(shown).toEqual([
      ['Waiting for you', ['8', '9']],
      ['To do', ['5', '3', '4', '10', '2']],
      ['In progress', ['7']],
      ['Done', ['6']],
    ]);
  });

  it('counts what waits', () => {
    expect(view.waiting).toBe(2);
    expect(waitingText(view.waiting)).toBe('Tracker: 2 waiting for you');
  });

  it('gives each row a key no other host has, and names the host only when there are several', () => {
    const twice = trackerView([hosts[1]!, { ...hosts[1]!, hostId: HOST_B, name: 'zeta', spaces: [] }], NOW);
    const keys = twice.groups.flatMap(({ rows }) => rows.map((row) => row.key));
    expect(new Set(keys).size).toBe(14);
    expect(rowIn(hostWith([item('1')])).line).toEqual(['widgets', 'codex, idle', '12 min']);
    expect(twice.groups[0]?.rows[0]?.line).toEqual(['widgets', 'mini', 'codex, idle', '12 min']);
  });

  it('says when the item was written and checked', () => {
    expect(rowIn(hostWith([item('1')])).about.times).toBe('Written 2 h ago, checked 12 min ago');
    const fresh = rowIn(hostWith([item('1', { writtenMs: NOW, checkedMs: NOW })]));
    expect(fresh.line.at(-1)).toBe('just now');
  });
});

describe('when an item can start', () => {
  /** The agent's words in the row, and why Start is off. */
  const starts = (view: HostView) => {
    const row = rowIn(view);
    return [row.line[1], row.start?.off];
  };
  const running = (state: Parameters<typeof agent>[0]) => [terminal(T8, 'codex', 'codex', 'running', agent(state))];

  it.each([
    ['working', 'codex, working'],
    ['idle', 'codex, idle'],
    ['done', 'codex, idle'],
    ['blocked', 'codex, waiting in its terminal'],
    ['error', 'codex, reports an error'],
    ['unknown', 'codex, status unknown'],
  ] as const)('on while its agent is there and %s', (state, words) => {
    expect(starts(hostWith([item('1')], running(state)))).toEqual([words, null]);
  });

  it.each([
    [{ ...HERE, presence: 'moved' }, 'codex moved to another space'],
    [{ ...HERE, presence: 'other_program' }, 'codex is gone; another program runs there'],
    [{ ...HERE, presence: 'gone' }, 'codex is gone'],
    [{ ...HERE, app: '', presence: 'gone' }, 'The agent is gone'],
    [null, 'agent unknown'],
  ] as const)('off with %o', (owner, words) => {
    expect(starts(hostWith([item('1', { owner })]))).toEqual([words, words]);
  });

  it('off when its terminal has ended or is not listed, whatever was known of it', () => {
    const ended = terminal(T8, 'codex', 'codex', 'exited', agent('idle'));
    expect(starts(hostWith([item('1')], [ended]))).toEqual(['codex is gone', 'codex is gone']);
    expect(starts(hostWith([item('1')], []))).toEqual(['codex is gone', 'codex is gone']);
  });

  it('off without a status, and when a prompt can not reach the agent', () => {
    const silent = terminal(T8, 'codex', 'codex', 'running');
    expect(starts(hostWith([item('1')], [silent]))).toEqual(['codex, status unknown', 'codex reports no status']);
    const refusal = 'codex has no way in';
    const deaf = terminal(T8, 'codex', 'codex', 'running', agent('idle'), null, refusal);
    expect(starts(hostWith([item('1')], [deaf]))).toEqual(['codex, idle', refusal]);
  });

  it('off, with every other action, while the host is offline or its list is an old one', () => {
    for (const patch of [{ connection: DROPPED, spacesLive: false }, { spacesLive: false }]) {
      const row = rowIn(hostWith([item('1')], [idle], patch));
      expect(row).toMatchObject({ session: null, offline: 'mini is offline', start: { off: 'mini is offline' } });
    }
    const session = { connectionNumber: '1', instance: 'core-a' };
    expect(rowIn(hostWith([item('1')]))).toMatchObject({ session, offline: null });
  });

  it.each(['waiting_on_operator', 'in_progress', 'blocked', 'done'] as const)('not at all for %s', (status) => {
    expect(rowIn(hostWith([item('1', { status, doneBy: status === 'done' ? 'agent' : null })])).start).toBeNull();
  });

  it('says who finished an item', () => {
    const done = (patch: Partial<TrackerItem>) => rowIn(hostWith([item('1', { status: 'done', ...patch })])).doneBy;
    expect(done({ doneBy: 'user' })).toBe('Done by you');
    // Its owner is there, but another agent of the space may have finished it.
    expect(done({ doneBy: 'agent' })).toBe('Done by an agent');
    expect(rowIn(hostWith([item('1')])).doneBy).toBeNull();
  });
});

it('looks through the spaces of a host once, not for each item', () => {
  const [idle, other] = [space(HOST_A, '/src/widgets', [terminal('hc:t8', 'codex')]), space(HOST_A, '/src/other', [terminal('hc:t9', 'x')])];
  let looked = 0;
  const { terminals } = other;
  Object.defineProperty(other, 'terminals', { get: () => { looked += 1; return terminals; } });
  const items = Array.from({ length: 50 }, (_, n) => item(String(n + 1), { owner: { ...HERE, terminal: 'hc:t9' as TermId } }));
  expect(trackerView([hostWith(items, [], { spaces: [idle, other] })], NOW).groups[0]?.rows).toHaveLength(50);
  expect(looked).toBe(1);
});

describe('once it was started', () => {
  type Delivery = Extract<ThreadMessage, { from: 'user' }>['delivery'];
  function start(delivery: Delivery, hold: HoldReason | null = null, patch: Partial<PanelRequest> = {}): PanelThread {
    const request: PanelRequest = {
      id: '42' as DecimalU64,
      origin: 'user',
      reached: delivery !== 'queued',
      phase: 'open',
      progress: null,
      messages: [{ from: 'user', text: 'start item 1', atMs: 1, queuedMs: 1, delivery }],
      createdMs: 1,
      updatedMs: 1,
      anchor: null,
      ...patch,
    };
    return { agent: { terminal: T8, app: 'codex' }, hold, otherApp: null, requests: [request], drafts: [] };
  }
  const shown = (thread: PanelThread, view: (items: TrackerItem[]) => HostView = hostWith) => {
    const { started, start: button } = rowIn(view([item('1', { start: thread })]));
    expect(button).toBeNull();
    return [started?.label, started?.note, started?.buttons.map(({ action }) => action), started?.disabled];
  };

  it('shows how far it got', () => {
    expect(shown(start('sending'))).toEqual(['Sending…', null, [], false]);
    expect(shown(start('queued', 'blocked'))).toEqual([
      'Waiting to send',
      'codex is waiting for an answer in its terminal',
      ['drop_start'],
      false,
    ]);
    expect(shown(start('sent'))).toEqual(['Sent to codex', null, ['drop_start'], false]);
    expect(shown(start('unsure'))).toEqual([
      'May not have arrived',
      "Check the agent's terminal first: it may have been typed",
      ['start_again', 'drop_start'],
      false,
    ]);
    expect(shown(start('queued', 'old'))).toEqual(['Not sent', 'Written over a day ago', ['start_again', 'drop_start'], false]);
  });

  it('is only sent again to an agent that is there, and offers no other one', () => {
    const gone = (items: TrackerItem[]) => hostWith(items, []);
    expect(shown(start('queued', 'gone'), gone)).toEqual(['Not sent', "The agent's terminal is gone.", ['drop_start'], false]);
    expect(shown(start('sent'), gone)).toEqual(['The agent is gone', null, ['drop_start'], false]);
  });

  it.each(['gone', 'moved'] as const)('says the agent is gone when it is %s, though a terminal of its ID runs', (presence) => {
    const items = [item('1', { start: start('sent'), owner: { ...HERE, presence } })];
    const elsewhere = [space(HOST_A, '/src/widgets'), space(HOST_A, '/src/other', [idle])];
    for (const view of [hostWith(items), hostWith(items, [], { spaces: elsewhere })]) {
      expect(rowIn(view).started).toMatchObject({ label: 'The agent is gone', buttons: [{ action: 'drop_start' }] });
    }
  });

  it('looks for the agent in the space of the item only', () => {
    const elsewhere = [space(HOST_A, '/src/widgets'), space(HOST_A, '/src/other', [idle])];
    expect(shown(start('sent'), (items) => hostWith(items, [], { spaces: elsewhere }))[0]).toBe('The agent is gone');
  });

  it('turns off while the host is offline', () => {
    const offline = (items: TrackerItem[]) => hostWith(items, [idle], { connection: DROPPED, spacesLive: false });
    expect(shown(start('unsure'), offline)).toEqual(['May not have arrived', 'mini is offline', ['drop_start'], true]);
  });

  it('counts the time the agent has been idle', () => {
    const view = trackerView([hostWith([item('1', { start: start('sent') })])], NOW, () => NOW - MINUTE);
    expect(itemRows(view.groups[0]?.rows ?? [])[0]?.started).toMatchObject({ label: 'No answer yet' });
  });

  it('goes with the to-do status, and with its request', () => {
    const moved = rowIn(hostWith([item('1', { status: 'in_progress', start: start('sent') })]));
    expect([moved.started, moved.start]).toEqual([null, null]);
    const over = rowIn(hostWith([item('1', { start: start('sent', null, { phase: 'closed' }) })]));
    expect([over.started, over.start]).toEqual([null, { off: null }]);
  });
});

describe('where to look', () => {
  const place = (patch: Partial<TrackerItem>, view: (items: TrackerItem[]) => HostView = hostWith) =>
    rowIn(view([item('1', patch)])).place;
  const inSpace = (path: string) => ({ hostId: HOST_A, path });
  const itsSpace = { kind: 'space', space: inSpace('/src/widgets') };
  const itsTerminal = { kind: 'terminal', space: inSpace('/src/widgets'), terminal: T8 };
  const ended = terminal(T8, 'codex', 'codex', 'exited');

  it('at the agent, or what runs in its terminal now', () => {
    expect(place({})).toEqual(itsTerminal);
    expect(place({ owner: { ...HERE, presence: 'other_program' } })).toEqual(itsTerminal);
  });

  it('at an agent that moved, in the space it is in now', () => {
    const elsewhere = (items: TrackerItem[]) =>
      hostWith(items, [], { spaces: [space(HOST_A, '/src/widgets'), space(HOST_A, '/src/other', [idle])] });
    expect(place({ owner: { ...HERE, presence: 'moved' } }, elsewhere)).toEqual({
      ...itsTerminal,
      space: inSpace('/src/other'),
    });
  });

  it('at a terminal that has ended while it is listed, else at the space', () => {
    const owner = { ...HERE, presence: 'gone' } as const;
    expect(place({ owner }, (items) => hostWith(items, [ended]))).toEqual(itsTerminal);
    expect(place({ owner }, (items) => hostWith(items, []))).toEqual(itsSpace);
    // The ID is another backend's by now.
    expect(place({ owner })).toEqual(itsSpace);
    expect(place({ owner: null })).toEqual(itsSpace);
  });

  it('nowhere, with the reason, without the space or the host', () => {
    const reason = "This space isn't there any more";
    expect(place({ owner: null, space: '/src/old' })).toEqual({ kind: 'none', reason });
    const offline = (items: TrackerItem[]) => hostWith(items, [idle], { connection: DROPPED, spacesLive: false });
    expect(place({}, offline)).toEqual({ kind: 'none', reason: 'mini is offline' });
  });
});

describe('a link says where it goes', () => {
  const page = (text: string, address: string) => ({ text, title: address, to: { kind: 'page', address }, off: null });
  it.each([
    ['https://github.com/acme/widgets/pull/12', 'acme/widgets#12'],
    ['https://github.com/acme/widgets.js/issues/7', 'acme/widgets.js#7'],
  ])('%s by its number', (url, text) => {
    expect(linkView(url)).toEqual(page(text, url));
  });

  it.each([
    ['https://github.com/acme/widgets/pull/12/files', 'github.com'],
    ['https://github.com/acme/widgets/pull/12?x=1', 'github.com'],
    ['https://github.com/acme/widgets/pull/12#top', 'github.com'],
    ['https://github.com/acme/widgets/pull/012', 'github.com'],
    ['https://github.com/acme/widgets', 'github.com'],
    ['http://github.com/acme/widgets/pull/12', 'github.com'],
    ['https://github.com.evil.example/acme/widgets/pull/12', 'github.com.evil.example'],
    ['https://github.com:8443/acme/widgets/pull/12', 'github.com:8443'],
    ['https://github.com@evil.example/acme/widgets/pull/12', 'evil.example'],
    ['https://ann:secret@github.com/acme/widgets/pull/12', 'github.com'],
  ])('%s by its host', (url, text) => {
    expect(linkView(url)).toEqual(page(text, url));
  });

  it('as the browser reads it, not as it was typed', () => {
    const shown = (url: string) => {
      const link = linkView(url);
      return [link?.text, link?.title];
    };
    expect(shown('https://GitHub.com/a/../acme/widgets/pull/12')).toEqual([
      'github.com',
      'https://github.com/acme/widgets/pull/12',
    ]);
    // A Cyrillic letter that looks like a Latin one.
    expect(shown('https://github.c\u{043E}m/acme/widgets/pull/12')).toEqual([
      'github.xn--cm-fmc',
      'https://github.xn--cm-fmc/acme/widgets/pull/12',
    ]);
    expect(shown('https://evil.example/\u{202E}21/llup/moc.buhtig')).toEqual([
      'evil.example',
      'https://evil.example/%E2%80%AE21/llup/moc.buhtig',
    ]);
  });

  it('not at all when it is no web address', () => {
    expect(linkView('javascript:alert(1)')).toBeNull();
    expect(linkView('https://')).toBeNull();
    const links = [{ url: 'file:///etc/passwd' }, { url: 'https://example.com/a' }];
    expect(rowIn(hostWith([item('1', { links })])).links).toEqual([page('example.com', 'https://example.com/a')]);
  });

  it('to a panel or a file of its space, by the panel’s title or the whole path', () => {
    const links = [
      { panel: { id: 'plan', title: 'Retry plan' } },
      { panel: { id: 'p-7', title: null } },
      { file: 'docs/retry plan.md' },
      { file: 'docs/\u{202E}dm.exe\u{200B}.md' },
    ];
    const space = { hostId: HOST_A, path: item('1').space };
    expect(rowIn(hostWith([item('1', { links })])).links).toEqual([
      { text: 'Panel: Retry plan', title: 'Shows the panel plan', to: { kind: 'panel', space, panel: 'plan', name: 'Retry plan' }, off: null },
      { text: 'Panel: p-7', title: 'Shows the panel p-7', to: { kind: 'panel', space, panel: 'p-7', name: 'p-7' }, off: null },
      { text: 'docs/retry plan.md', title: 'Opens the file docs/retry plan.md', to: { kind: 'file', space, path: 'docs/retry plan.md' }, off: null },
      {
        text: 'docs/\\u{202e}dm.exe\\u{200b}.md', title: 'Opens the file docs/\\u{202e}dm.exe\\u{200b}.md',
        to: { kind: 'file', space, path: 'docs/\u{202E}dm.exe\u{200B}.md' }, off: null,
      },
    ]);
  });

  it('and two paths never look the same', () => {
    const paths = ['a\u{202E}b.md', 'a\\u{202e}b.md', 'a\\\\u{202e}b.md', 'a b.md', 'a  b.md', 'a\u{A0}b.md', 'a   b.md', ' a b.md', 'a \u{A0}b.md'];
    const links = paths.map((file) => ({ file }));
    const shown = rowIn(hostWith([item('1', { links })])).links.map(({ text }) => text);
    expect(shown.slice(0, 4)).toEqual(['a\\u{202e}b.md', 'a\\\\u{202e}b.md', 'a\\\\\\\\u{202e}b.md', 'a b.md']);
    // As the page draws them, which makes one space of several.
    expect(new Set(shown.map((text) => text.trim().replace(/\s+/g, ' '))).size).toBe(paths.length);
  });

  it('and is off with the reason while its space can’t be shown, a web page never', () => {
    const links = [{ url: 'https://example.com/a' }, { file: 'a.md' }];
    const off = (host: HostView) => rowIn(host).links.map((link) => link.off);
    expect(off(hostWith([item('1', { links, space: '/src/old' })]))).toEqual([null, "This space isn't there any more"]);
    expect(off(hostWith([item('1', { links })], [idle], { connection: DROPPED, spacesLive: false }))).toEqual([null, 'mini is offline']);
  });
});

describe('the filter of a tile', () => {
  const shown = (view: ReturnType<typeof trackerView>) => view.groups.flatMap(({ rows }) => rows.map(({ key }) => key));
  const items = [
    item('1'), item('2', { space: '/src/other', owner: { ...HERE, presence: 'moved' } }), item('3', { owner: { ...HERE, presence: 'other_program' } }),
    item('4', { status: 'waiting_on_operator', owner: { ...HERE, terminal: 'hc:t9' as TermId } }), item('5', { owner: null }),
  ];
  // The other host has the same path, and its core the same terminal ID.
  const view = trackerView([hostWith(items), { ...hostWith([item('1'), item('6', { status: 'waiting_on_operator' })]), name: 'two', hostId: HOST_B }], NOW);
  const here = { hostId: HOST_A, path: '/src/widgets' };

  it('keeps the rows of the space, on its host', () => {
    expect(shown(filterTracker(view, 'space', { space: here, agent: null }))).toEqual([`${HOST_A}:4`, `${HOST_A}:1`, `${HOST_A}:3`, `${HOST_A}:5`]);
  });

  it('keeps the rows of the agent, in whatever space, not those of one that had its terminal before', () => {
    const own = filterTracker(view, 'agent', { space: here, agent: T8 });
    expect(shown(own)).toEqual([`${HOST_A}:1`, `${HOST_A}:2`]);
    expect(own.groups.map(({ status }) => status)).toEqual(['todo']);
    expect(shown(filterTracker(view, 'agent', { space: here, agent: null }))).toEqual([]);
  });

  it('leaves the number of what waits', () => {
    expect(view.waiting).toBe(2);
    expect(filterTracker(view, 'agent', { space: here, agent: T8 }).waiting).toBe(2);
    expect(filterTracker(view, 'all', { space: here, agent: null })).toBe(view);
  });
});

describe('what waits in each space (#540)', () => {
  const HERE_ID = spaceKeyId({ hostId: HOST_A, path: '/src/widgets' });
  const OTHER_ID = spaceKeyId({ hostId: HOST_A, path: '/src/other' });
  const asked = (path: string): Question => ({
    space: path, panel: 'notes', request: '1' as DecimalU64, asking: 1, title: null, text: 'Now?', askedMs: NOW, agent: null, cut: false, closed: false,
  });
  const counts = (...hosts: HostView[]) => {
    const { waiting, waitingIn } = trackerView(hosts, NOW);
    return { waiting, in: Object.fromEntries(waitingIn) };
  };

  it.each([
    ['waiting_on_operator', 1], ['todo', 0], ['in_progress', 0], ['blocked', 0], ['done', 0],
  ] as const)('counts an item that is %s %i times, and never one that is postponed or away', (status, count) => {
    const one = item('1', { status });
    const expected = count === 0 ? { waiting: 0, in: {} } : { waiting: 1, in: { [HERE_ID]: 1 } };
    expect(counts(hostWith([one]))).toEqual(expected);
    expect(counts(hostWith([{ ...one, postponedUntilMs: NOW + 1 }]))).toEqual({ waiting: 0, in: {} });
    // Due again.
    expect(counts(hostWith([{ ...one, postponedUntilMs: NOW }]))).toEqual(expected);
    for (const away of [{ connection: DROPPED }, { spacesLive: false }]) {
      expect(counts(hostWith([one], undefined, away))).toEqual({ waiting: 0, in: {} });
    }
  });

  it('adds the questions, and keeps spaces of one path on two hosts apart', () => {
    const mini = hostWith([item('1', { status: 'waiting_on_operator' })], undefined, { questions: [asked('/src/widgets'), asked('/src/other')], questionsTotal: 2 });
    const studio = { ...hostWith([item('1', { status: 'waiting_on_operator' })]), name: 'studio', hostId: HOST_B };
    expect(counts(mini, studio)).toEqual({ waiting: 4, in: { [HERE_ID]: 2, [OTHER_ID]: 1, [spaceKeyId({ hostId: HOST_B, path: '/src/widgets' })]: 1 } });
    expect(counts({ ...mini, connection: DROPPED }, studio).waiting).toBe(1);
  });

  it('has the questions its host sent no text of in the total only', () => {
    expect(counts(hostWith([], undefined, { questions: [asked('/src/other')], questionsTotal: 5 }))).toEqual({ waiting: 5, in: { [OTHER_ID]: 1 } });
  });

  it('lists nothing for a space when none is selected', () => {
    expect(filterTracker(trackerView([hostWith([item('1')])], NOW), 'space', { space: null, agent: null }).groups).toEqual([]);
  });
});

describe('questions of agents (#503)', () => {
  const question = (request: string, patch: Partial<Question> = {}): Question => ({
    space: '/src/widgets',
    panel: 'notes',
    request: request as DecimalU64,
    asking: 1,
    title: 'Release notes',
    text: `Question ${request}`,
    askedMs: NOW - 60 * MINUTE,
    agent: HERE,
    cut: false, closed: false,
    ...patch,
  });
  const waitingItem = (id: string, statusMs: number) => item(id, { status: 'waiting_on_operator', statusMs });
  const asked = (hosts: HostView[]) => trackerView(hosts, NOW).groups.find(({ status }) => status === 'waiting_on_operator')!;
  const keys = (rows: ReturnType<typeof asked>['rows']) => rows.map((row) => (isQuestion(row) ? `q${row.question.request}` : `i${row.item.id}`));
  const items = [waitingItem('1', NOW - 90 * MINUTE), waitingItem('2', NOW - 30 * MINUTE)];

  it('stand among the items that wait, by age, and count with them', () => {
    const host = hostWith(items, [idle], { questions: [question('7')], questionsTotal: 1 });
    const view = trackerView([host], NOW);
    expect(keys(asked([host]).rows)).toEqual(['i1', 'q7', 'i2']);
    expect(view.waiting).toBe(3);
    expect(asked([host]).count).toBe(3);
  });

  it('show with no item at all, with where they are and who asks', () => {
    const [row] = asked([hostWith([], [idle], { questions: [question('7')], questionsTotal: 1 })]).rows;
    expect(row).toMatchObject({ offline: null, line: ['Question on Release notes', 'widgets', 'codex, idle', '1 h'] });
  });

  it('name the panel by its ID without a title, the host when there are several, and an agent that is gone', () => {
    const view = hostWith([], [idle], {
      questions: [question('7', { title: null, agent: { ...HERE, presence: 'gone' } })], questionsTotal: 1,
    });
    const two = { ...hostWith([]), name: 'two', hostId: HOST_B };
    expect(asked([view, two]).rows[0]).toMatchObject({ line: ['Question on notes', 'widgets', 'mini', 'codex is gone', '1 h'] });
  });

  it('show their number when a host sent none of them', () => {
    const view = trackerView([hostWith([], [idle], { questions: [], questionsTotal: 3 })], NOW);
    expect(view.waiting).toBe(3);
    expect(view.groups.map(({ status, count, rows }) => [status, count, rows.length])).toEqual([['waiting_on_operator', 3, 0]]);
  });

  it('count those a host did not send', () => {
    const host = hostWith([], [idle], { questions: [question('7')], questionsTotal: 101 });
    expect(trackerView([host], NOW).waiting).toBe(101);
    expect(asked([host]).count).toBe(101);
  });

  it('of an offline host show and do not count', () => {
    const host = hostWith(items, [idle], { questions: [question('7')], questionsTotal: 101, connection: DROPPED });
    const group = asked([host]);
    expect(keys(group.rows)).toEqual(['i1', 'q7', 'i2']);
    expect(group.rows[1]).toMatchObject({ offline: 'mini is offline' });
    expect(group.count).toBe(2);
    expect(trackerView([host], NOW).waiting).toBe(0);
  });

  it('are filtered by their space and their agent', () => {
    const view = trackerView([hostWith([], [idle], {
      questions: [question('7'), question('8', { space: '/src/other', agent: { ...HERE, presence: 'moved' } })],
      questionsTotal: 101,
    })], NOW);
    const selection = { space: { hostId: HOST_A, path: '/src/widgets' }, agent: null };
    const space = filterTracker(view, 'space', selection);
    expect(space.groups.map(({ count, rows }) => [count, keys(rows)])).toEqual([[1, ['q7']]]);
    const agents = filterTracker(view, 'agent', { ...selection, agent: T8 });
    expect(agents.groups.map(({ count, rows }) => [count, keys(rows)])).toEqual([[2, ['q7', 'q8']]]);
    expect(space.waiting).toBe(101);
  });
});

it.each([undefined, 'no', 0])('leaves out a question that says %s of being cut, and keeps the other', (cut) => {
  const json = JSON.parse(JSON.stringify(loadFixtureSnapshot()));
  json.hosts[0].questions[0].cut = cut;
  json.hosts[0].questions[1].cut = true;
  expect(parseHostsSnapshot(json).hosts[0]?.questions?.map((each) => [each.request, each.cut])).toEqual([['43', true]]);
});

it.each([undefined, '1', -1, 0.5])('leaves out a question whose place is %s, and keeps the other', (asking) => {
  const json = JSON.parse(JSON.stringify(loadFixtureSnapshot()));
  json.hosts[0].questions[0].asking = asking;
  expect(parseHostsSnapshot(json).hosts[0]?.questions?.map((each) => each.request)).toEqual(['43']);
});

it('takes a number of questions that is no count as none', () => {
  const read = (questionsTotal: unknown) => {
    const json = JSON.parse(JSON.stringify(loadFixtureSnapshot()));
    json.hosts[0].questionsTotal = questionsTotal;
    return parseHostsSnapshot(json).hosts[0]?.questionsTotal;
  };
  expect([101, 0, -1, 1.5, 2 ** 53, '3', null].map(read)).toEqual([101, 0, 0, 0, 0, 0, 0]);
});
