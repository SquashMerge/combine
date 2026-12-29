import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { type DecimalU64, type HostId, type TermId } from '../../src/model/ids';
import {
  type CommentAnchor,
  type DiffAnchor,
  type HoldReason,
  type PanelRequest,
  type PanelThread,
  type PartAnchor,
  type ItemText, type PassageAnchor,
  type RequestView,
  type ThreadMessage,
  type ThreadPhase,
  type ThreadTerminal,
  commentLabel,
  linesFixed,
  linesLabel,
  parsePanelThread,
  requestView,
  sameAnchor,
  sameLines,
  subjectLabel,
  subjectOf,
  quotedPath,
  requestAbout,
  unquotable,
} from '../../src/model/panelThreads';
import type { PanelPort } from '../../src/ipc/port';
import type { SpaceKey } from '../../src/model/space';
import { ThreadStore } from '../../src/shell/usePanelThreads';

const TERMINAL = 'hc:t8' as TermId;
const AGENT = { terminal: TERMINAL, app: 'codex' };
const NOW = 100_000;

type Delivery = Extract<ThreadMessage, { from: 'user' }>['delivery'];

const user = (delivery: Delivery, text = 'Rerun the tests'): ThreadMessage =>
  ({ from: 'user', text, atMs: 1, queuedMs: 1, delivery });
const agent = (kind: 'reply' | 'question' | 'done' | 'error', text: string, proven = true): ThreadMessage =>
  ({ from: 'agent', text, atMs: 2, kind, by: proven ? AGENT : null });

function request(phase: ThreadPhase, messages: ThreadMessage[], patch: Partial<PanelRequest> = {}): PanelRequest {
  return { id: '1' as DecimalU64, origin: 'user', reached: true, phase, progress: null, messages, createdMs: 1, updatedMs: 2, anchor: null, ...patch };
}

function thread(hold: HoldReason | null = null, bound: PanelThread['agent'] = AGENT): PanelThread {
  return { agent: bound, hold, otherApp: null, requests: [], drafts: [] };
}

type State = NonNullable<ThreadTerminal['agent']>['state'];

function terminal(state: State | null, idleForMs?: number): ThreadTerminal {
  return {
    id: TERMINAL,
    state: 'running',
    agent: state === null ? null : { state, word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64 },
    ...(idleForMs === undefined ? {} : { idleSinceMs: NOW - idleForMs }),
  };
}

/** A view as one line: label, note, then what can be pressed. */
function line({ label, note, buttons, agentSelect, spinner, disabled }: RequestView) {
  return {
    label,
    note,
    buttons: buttons.map((button) => button.label),
    agentSelect,
    spinner,
    disabled,
  };
}

function shows(label: string, note: string | null, buttons: string[] = [], extra: { agentSelect?: boolean; spinner?: boolean } = {}) {
  return { label, note, buttons, agentSelect: false, spinner: false, disabled: false, ...extra };
}

const view = (
  of: PanelRequest,
  on: PanelThread = thread(),
  terminals: ThreadTerminal[] = [terminal('working')],
) => line(requestView(of, on, terminals, NOW));

describe('a finished request', () => {
  it.each([
    ['done', 'Done'],
    ['error', 'Couldn\'t do it'],
    ['closed', 'Closed'],
  ] as const)('%s shows its last text and no button', (phase, label) => {
    expect(view(request(phase, [user('sent'), agent('done', 'Reran them.')]))).toEqual(shows(label, 'Reran them.'));
  });

  it('says it was not sent when it never reached an agent or its answer is still queued', () => {
    expect(view(request('closed', [user('queued')], { reached: false }))).toEqual(shows('Closed', 'Not sent'));
    expect(view(request('closed', [user('sent'), agent('question', 'Which?'), user('queued', 'All')]))).toEqual(
      shows('Closed', 'Not sent'),
    );
  });

  it('wins over a last answer that is still unsure', () => {
    expect(view(request('done', [user('unsure'), agent('done', 'Reran them.')]))).toEqual(shows('Done', 'Reran them.'));
  });

  it.each(['done', 'error'] as const)(
    'shows the %s answer of a request queued again by Send again, not one whose answer waits',
    (phase) => {
      const label = phase === 'done' ? 'Done' : "Couldn't do it";
      expect(view(request(phase, [user('queued'), agent(phase, 'Reran them.')]))).toEqual(shows(label, 'Reran them.'));
      const answered = [user('sent'), agent('question', 'Which?'), user('queued', 'All'), agent(phase, 'Reran them.')];
      expect(view(request(phase, answered))).toEqual(shows(label, 'Not sent'));
    },
  );
});


describe('a question', () => {
  it('names the agent that asked only when it is proven', () => {
    const asked = [user('sent'), agent('question', 'Which ones?')];
    expect(view(request('waiting', asked))).toEqual(shows('codex asks', 'Which ones?', ['Answer', 'Drop request']));
    const unproven = [user('sent'), agent('question', 'Which ones?', false)];
    expect(view(request('waiting', unproven))).toEqual(shows('The agent asks', 'Which ones?', ['Answer', 'Drop request']));
  });

  it('wins over an answer that is still unsure, and over the terminal', () => {
    const messages = [user('sent'), agent('question', 'Which ones?'), user('unsure', 'All')];
    expect(view(request('waiting', messages), thread('gone'), [])).toEqual(
      shows('codex asks', 'Which ones?', ['Answer', 'Drop request']),
    );
  });
});

describe('a queued message', () => {
  const queued = request('open', [user('queued')], { reached: false });
  const select = { agentSelect: true };

  it.each<[HoldReason | null, ReturnType<typeof shows>]>([
    ['no_agent', shows('Choose an agent', null, ['Send', 'Drop request'], select)],
    ['panel_unavailable', shows('Waiting to send', 'Combine can\'t read this panel now', ['Drop request'])],
    ['blocked', shows('Waiting to send', 'codex is waiting for an answer in its terminal', ['Drop request'])],
    ['not_saved', shows('Waiting to send', 'Combine can\'t save this request. It keeps trying.', ['Drop request'])],
    ['busy', shows('Sending…', null)],
    [null, shows('Sending…', null)],
    ['gone', shows('Not sent', 'The agent\'s terminal is gone. Choose another agent.', ['Send', 'Drop request'], select)],
    ['other_program', shows('Not sent', 'Another program runs in that terminal now', ['Send', 'Drop request'], select)],
    ['old', shows('Not sent', 'Written over a day ago', ['Send to codex', 'Drop request'])],
  ])('held as %s', (hold, expected) => {
    expect(view(queued, thread(hold))).toEqual(expected);
  });

  it('is what an answer to a working request shows too', () => {
    const answered = request('working', [user('sent'), user('queued', 'All')]);
    expect(view(answered, thread('blocked'))).toEqual(
      shows('Waiting to send', 'codex is waiting for an answer in its terminal', ['Drop request']),
    );
  });
});

describe('a message on its way', () => {
  it('that may not have arrived offers another agent when there is none, or it is gone', () => {
    const of = request('open', [user('unsure')]);
    const select = shows(
      'May not have arrived',
      'Check the agent\'s terminal first: it may have been typed',
      ['Send again', 'Drop request'],
      { agentSelect: true },
    );
    expect(view(of, thread(null, null))).toEqual(select);
    expect(view(of, thread(null), [])).toEqual(select);
    expect(view(of, thread(null), [{ ...terminal('working'), state: 'exited' }])).toEqual(select);
    expect(view(of, thread('gone'))).toEqual(select);
  });

  it('is sending, or may not have arrived', () => {
    expect(view(request('open', [user('sending')]))).toEqual(shows('Sending…', null));
    expect(view(request('open', [user('unsure')]))).toEqual(
      shows('May not have arrived', 'Check the agent\'s terminal first: it may have been typed', ['Send again', 'Drop request']),
    );
  });
});

describe.each([
  ['sent', request('open', [user('sent')]), 'Sent to codex', null, false],
  ['working', request('working', [user('sent')], { progress: 'Reading the log' }), 'Working', 'Reading the log', true],
] as const)('a %s request', (_name, of, label, progress, spinner) => {
  const on = (terminals: ThreadTerminal[]) => view(of, thread(), terminals);
  const extra = { spinner };

  it('says the agent is gone when its terminal is', () => {
    const gone = shows('The agent is gone', null, ['Send again', 'Drop request'], { agentSelect: true });
    expect(on([])).toEqual(gone);
    expect(on([{ ...terminal('working'), state: 'exited' }])).toEqual(gone);
    expect(view(of, thread(null, null))).toEqual(gone);
  });

  it('says what the agent\'s terminal needs', () => {
    expect(on([terminal('blocked')])).toEqual(shows(label, 'codex is waiting in its terminal', ['Drop request'], extra));
    expect(on([terminal('error')])).toEqual(
      shows(label, 'codex reports an error in its terminal', ['Send again', 'Drop request'], extra),
    );
    const unknown = shows(label, 'codex\'s status is unknown: look at its terminal', ['Send again', 'Drop request'], extra);
    expect(on([terminal('unknown')])).toEqual(unknown);
    expect(on([terminal(null)])).toEqual(unknown);
  });

  it.each(['idle', 'done'] as const)('says there is no answer after 30 s %s', (state) => {
    const plain = shows(label, progress, ['Drop request'], extra);
    expect(on([terminal(state)])).toEqual(plain);
    expect(on([terminal(state, 29_999)])).toEqual(plain);
    expect(on([terminal(state, 30_000)])).toEqual(
      shows(
        'No answer yet',
        'codex is idle and hasn\'t answered. If this keeps happening, restart the agent.',
        ['Send again', 'Drop request'],
      ),
    );
    const replied = { ...of, messages: [...of.messages, agent('reply', 'It was the cache.')] };
    expect(view(replied, thread(), [terminal(state, 30_000)])).toEqual(shows('Replied', 'It was the cache.', ['Drop request']));
  });

  it('otherwise shows how far it got', () => {
    expect(on([terminal('working', 60_000)])).toEqual(shows(label, progress, ['Drop request'], extra));
  });
});

it('keeps the label and buttons offline, with the reason and everything off', () => {
  const terminals = [terminal('working')];
  const shown = requestView(request('open', [user('unsure')]), thread(), terminals, NOW, 'Host disconnected');
  expect(line(shown)).toEqual({
    ...shows('May not have arrived', 'Host disconnected', ['Send again', 'Drop request']),
    disabled: true,
  });
});

it('names each button\'s action', () => {
  const actions = (of: PanelRequest, hold: HoldReason | null = null) =>
    requestView(of, thread(hold), [], NOW).buttons.map((button) => button.action);
  expect(actions(request('waiting', [user('sent'), agent('question', 'Which?')]))).toEqual(['answer', 'close']);
  expect(actions(request('open', [user('queued')]), 'old')).toEqual(['send', 'close']);
  expect(actions(request('open', [user('unsure')]))).toEqual(['send_again', 'close']);
});

it('reads the program that runs where the agent was', () => {
  const read = (otherApp: unknown) => parsePanelThread({ agent: null, hold: null, otherApp, requests: [], drafts: [] }).otherApp;
  expect([read(null), read(''), read('claude-code')]).toEqual([null, '', 'claude-code']);
  expect(() => read(undefined)).toThrow();
  expect(() => read(1)).toThrow();
});

it('tells comments on two review threads of the same lines apart', () => {
  const own: DiffAnchor = {
    type: 'diff', path: 'a.ts', side: 'new', section: 0, start: 1, end: 2, blob: null, lines: [], subject: null, lost: false,
  };
  const on = (url: string | null, text = 'Why?'): DiffAnchor =>
    ({ ...own, about: { url, said: [{ author: 'ann', text, cut: false }], left: 0 } });
  expect(sameLines(own, { ...own, lost: true })).toBe(true);
  expect(sameLines(on('https://git.example/1'), on('https://git.example/1', 'With a reply since'))).toBe(true);
  expect(sameLines(on('https://git.example/1'), on('https://git.example/2'))).toBe(false);
  expect(sameLines(own, on('https://git.example/1'))).toBe(false);
  expect(sameLines(own, on(null))).toBe(false);
  expect(sameLines(on(null), on(null))).toBe(true);
});

it('takes the same numbers in another version of the file, or against another base, for other lines', () => {
  const own: DiffAnchor = {
    type: 'diff', path: 'a.ts', side: 'new', section: 0, start: 3, end: 3, blob: 'aaaaaaa', lines: [], lost: false,
    subject: { id: 'local', label: 'local changes since HEAD (1111111)' },
  };
  const since = { ...own, subject: { id: 'local', label: 'local changes since HEAD (2222222)' } };
  expect(sameLines(own, { ...own, blob: 'bbbbbbb' })).toBe(false);
  // The same version has the same lines, whatever it is compared with.
  expect(sameLines(own, since)).toBe(true);
  expect(sameLines({ ...own, blob: null }, { ...since, blob: null })).toBe(false);
  expect(sameLines({ ...own, blob: null }, { ...own, blob: null })).toBe(true);
});

it('quotes a path as the daemon types it, so that the limit counts the same bytes', () => {
  const { paths } = JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures/diff-quotes.json'), 'utf8')) as {
    paths: { path: string; quoted: string }[];
  };
  expect(paths.length).toBeGreaterThan(0);
  for (const { path, quoted } of paths) expect(quotedPath(path, true)).toBe(quoted);
});

describe('comments on a passage and on a part of a diagram', () => {
  const diff: DiffAnchor = {
    type: 'diff', path: 'a.ts', side: 'new', section: 0, start: 1, end: 2, blob: null, lines: [], subject: null, lost: false,
  };
  const passage: PassageAnchor = {
    type: 'passage', file: 'docs/plan.md', start: 41, end: 43, text: 'We wait.', cut: false, before: 'a', after: 'b', only: { text: true, before: true, after: true, both: true, gap: true }, lost: false,
  };
  const note: PassageAnchor = { ...passage, file: null, start: 3, end: 5 };
  const node: PartAnchor = { type: 'part', kind: 'node', id: 'B', text: 'Retry?', cut: false, lost: false };
  const block = {
    file: 'docs/plan.md', start: 12, end: 30, hash: '0123456789abcdef', before: 'a', after: 'b',
    once: true, between: true, alone: false, relabelled: false,
  };
  const inFile: PartAnchor = { ...node, note: block };
  const inNote: PartAnchor = { ...node, note: { ...block, file: null } };
  const group: PartAnchor = { ...node, kind: 'group', id: 'S', text: 'Store' };

  it('are named by their lines, or by their kind and ID', () => {
    const all: CommentAnchor[] = [diff, passage, note, { ...note, end: 3 }, node, group, { ...node, text: '' }, { ...node, text: 'Try\nagain' }];
    expect(all.map(linesLabel)).toEqual([
      'a.ts, new lines 1–2', 'docs/plan.md, lines 41–43', 'Lines 3–5 of this note', 'Line 3 of this note',
      'Node B, "Retry?"', 'Group S, "Store"', 'Node B', 'Node B, "Try again"',
    ]);
    expect([passage, note, group].map(commentLabel)).toEqual([
      'Comment on docs/plan.md, lines 41–43', 'Comment on lines 3–5 of this note', 'Comment on group S, "Store"',
    ]);
  });

  it('are the same comment by their words and neighbours, or by kind, ID and label, whatever the lines are now', () => {
    expect(sameAnchor(passage, { ...passage, start: 50, end: 52, only: { text: false, before: false, after: false, both: false, gap: false }, lost: true })).toBe(true);
    for (const other of [{ file: null }, { text: 'We' }, { before: 'x' }, { after: 'x' }]) {
      expect(sameAnchor(passage, { ...passage, ...other })).toBe(false);
    }
    expect(sameAnchor(node, { ...node, lost: true })).toBe(true);
    for (const other of [{ kind: 'group' as const }, { id: 'C' }, { text: 'Try' }]) expect(sameAnchor(node, { ...node, ...other })).toBe(false);
    expect([sameAnchor(diff, passage), sameAnchor(passage, node), sameAnchor(node, diff), sameAnchor(diff, { ...diff })])
      .toEqual([false, false, false, true]);
    expect([diff, passage, node].map((anchor) => linesFixed({ anchor, id: null, by: 'key' } as never))).toEqual([false, true, true]);
  });

  it('501: on a part of a document’s diagram are the same by their block too, whatever its lines are now', () => {
    expect(sameAnchor(inFile, { ...inFile, note: { ...block, start: 50, end: 68, once: false, between: false, alone: true, relabelled: true } })).toBe(true);
    expect(sameAnchor(inFile, node)).toBe(false);
    for (const other of [{ file: null }, { hash: 'fedcba9876543210' }, { before: 'x' }, { after: 'x' }]) {
      expect(sameAnchor(inFile, { ...inFile, note: { ...block, ...other } })).toBe(false);
    }
  });

  it('501: on a part of a document’s diagram are in that document', () => {
    expect([inFile, inNote].map(subjectOf)).toEqual(['file:docs/plan.md', 'note']);
    expect([inFile, inNote].map(subjectLabel)).toEqual(['In docs/plan.md', "In this panel's earlier text"]);
    const at = (file: string): PartAnchor => ({ ...node, note: { ...block, file } });
    expect([at('é'.repeat(511)), at(`${'é'.repeat(511)}a`)].map(unquotable)).toEqual([false, true]);
  });

  it('501: are read with their block, and refused with one that isn’t whole', () => {
    const read = (anchor: unknown) => parsePanelThread({
      agent: null, hold: null, otherApp: null, requests: [], drafts: [{ id: '1', text: 'Why?', anchor, createdMs: 1, updatedMs: 1 }],
    }).drafts[0]!.anchor;
    expect([node, inFile, inNote].map(read)).toEqual([node, inFile, inNote]);
    for (const key of Object.keys(block)) expect(() => read({ ...node, note: { ...block, [key]: undefined } })).toThrow(key);
  });

  it('16: tell what they are in', () => {
    expect([diff, passage, note, node, group].map(subjectOf)).toEqual(['diff:', 'file:docs/plan.md', 'note', 'diagram', 'diagram']);
    expect([diff, passage, note, node].map(subjectLabel))
      .toEqual(['Another diff', 'In docs/plan.md', "In this panel's earlier text", 'In an earlier diagram']);
  });

  it('are refused for a path or an ID that is too long to quote', () => {
    expect([diff, passage, note, node, { ...passage, file: 'é'.repeat(511) }, { ...node, id: 'é'.repeat(255) }].map(unquotable))
      .toEqual([false, false, false, false, false, false]);
    expect([{ ...passage, file: `${'é'.repeat(511)}a` }, { ...node, id: `${'é'.repeat(255)}a` }].map(unquotable)).toEqual([true, true]);
  });

  describe('515: on a passage of a record’s text', () => {
    const subject = { id: '0123456789abcdef', label: 'acme/widgets#12' };
    const at = (over: Partial<ItemText> = {}): PassageAnchor => ({
      ...note, of: { subject, part: 'comment', id: 'c1', author: 'ann', url: 'https://tracker.test/12#c1', ...over },
    });
    const all = [at(), at({ author: null }), at({ part: 'review' }), at({ part: 'description', id: null, author: null })];

    it('are named by whose text it is', () => {
      expect(all.map(linesLabel)).toEqual(["ann's comment", 'A comment', "ann's review", 'The description']);
      expect(all.map(commentLabel)).toEqual(["Comment on ann's comment", 'Comment on a comment', "Comment on ann's review", 'Comment on the description']);
      expect(all.map(subjectOf)).toEqual(all.map(() => 'text:0123456789abcdef'));
      expect([at(), at({ subject: { ...subject, label: '' } })].map(subjectLabel)).toEqual(['acme/widgets#12', 'Another record']);
    });

    it('are the same comment by the text’s ID, whatever its author, link or label are now', () => {
      expect(sameAnchor(at(), at({ author: null, url: null, subject: { ...subject, label: 'renamed' } }))).toBe(true);
      for (const other of [{ id: 'c2' }, { part: 'review' as const }, { subject: { ...subject, id: 'fedcba9876543210' } }]) {
        expect(sameAnchor(at(), at(other))).toBe(false);
      }
      expect([sameAnchor(at(), note), sameAnchor(note, at())]).toEqual([false, false]);
    });

    it('are read whole or refused', () => {
      const read = (anchor: unknown) => parsePanelThread({
        agent: null, hold: null, otherApp: null, requests: [], drafts: [{ id: '1', text: 'Why?', anchor, createdMs: 1, updatedMs: 1 }],
      }).drafts[0]!.anchor;
      expect(all.map(read)).toEqual(all);
      for (const key of ['subject', 'part', 'id', 'author', 'url']) expect(() => read(at({ [key]: undefined }))).toThrow(key);
      expect(() => read(at({ part: 'title' as never }))).toThrow('part');
    });
  });
});

describe('what a plugin’s page puts in the box', () => {
  const SPACE: SpaceKey = { hostId: 'host-1' as HostId, path: '/work' };
  const CHOICE = { terminal: TERMINAL, seen: null, instance: null };
  const LINES: DiffAnchor = {
    type: 'diff', path: 'a.ts', side: 'new', section: 0, start: 1, end: 1, blob: null, lines: [{ text: 'a', changed: true, cut: false }], subject: null, lost: false,
  };
  const session = { connectionNumber: '1' as DecimalU64, instance: 'core-a' };

  it('is the label with the text quoted, and nothing the user can’t see', () => {
    expect(requestAbout({ label: ' save ', text: 'calls\r\n\n\twrite\n' })).toBe('save\n\n> calls\n>\n> \twrite\n\n');
    expect(requestAbout({ label: 'save', text: '' })).toBe('save\n\n');
    const tag = String.fromCodePoint(0xe0041);
    expect(requestAbout({ label: `sa\u202eve${tag}`, text: `a\u2028b\u0007\u200b${tag}` })).toBe('save\n\n> ab\n\n');
    expect(requestAbout({ label: `\u200b${tag}`, text: 'a' })).toBeNull();
  });

  it('a prefill never replaces work', async () => {
    const never = (): Promise<never> => new Promise(() => undefined);
    const work: [string, (store: ThreadStore) => void, string][] = [
      ['an empty box', (store) => store.open(SPACE, 'p', CHOICE), 'is open'],
      ['a box with text', (store) => { store.open(SPACE, 'p', CHOICE); store.setDraft(SPACE, 'p', 'mine'); }, 'is open'],
      ['a closed draft', (store) => { store.open(SPACE, 'p', CHOICE); store.setDraft(SPACE, 'p', 'mine'); store.close(SPACE, 'p'); }, 'not sent'],
      ['an answer', (store) => store.open(SPACE, 'p', CHOICE, '3' as DecimalU64), 'is open'],
      ['a closed answer', (store) => { store.open(SPACE, 'p', CHOICE, '3' as DecimalU64); store.setDraft(SPACE, 'p', 'yes'); store.close(SPACE, 'p'); }, 'not sent'],
      ['a comment', (store) => store.pick(SPACE, 'p', LINES, 'pointer', false, CHOICE, session), 'is open'],
      ['a request being sent', (store) => { store.open(SPACE, 'p', CHOICE); store.setDraft(SPACE, 'p', 'mine'); void store.send(SPACE, 'p', TERMINAL, session); store.close(SPACE, 'p'); }, 'being sent'],
      ['an action being sent', (store) => void store.act(SPACE, 'p', { type: 'close', id: '3' as DecimalU64 }, session), 'being sent'],
      ['a panel being closed', (store) => store.dismiss(SPACE, 'p'), 'being closed'],
    ];
    for (const [name, start, why] of work) {
      const store = new ThreadStore({ sendPanelRequest: never, actOnPanelThread: never } as unknown as PanelPort);
      start(store);
      const before = store.entry(SPACE, 'p');
      expect(store.prefill(SPACE, 'p', CHOICE, 'theirs'), name).toContain(why);
      expect(store.entry(SPACE, 'p'), name).toBe(before);
    }
    const store = new ThreadStore(undefined);
    // Emptied by the user, so nothing is kept.
    store.open(SPACE, 'p', CHOICE);
    store.setDraft(SPACE, 'p', '');
    store.close(SPACE, 'p');
    expect(store.prefill(SPACE, 'p', CHOICE, 'theirs')).toBeNull();
    expect(store.entry(SPACE, 'p')).toMatchObject({ open: true, replyTo: null, comment: null, drafts: { '': 'theirs' }, choice: CHOICE, wantsFocus: true, askKey: null });
  });
});
