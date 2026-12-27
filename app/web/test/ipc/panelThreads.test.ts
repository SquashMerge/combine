import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import { type DecimalU64, type HostId, type TermId } from '../../src/model/ids';
import { type DiffAnchor, type NewPanelDraft, type NewPanelRequest, type ThreadAction, parsePanelThread } from '../../src/model/panelThreads';
import { type PanelsEvent, PanelRequestError, parsePanelsChanged } from '../../src/model/panels';
import type { ActionSession } from '../../src/model/terminalActions';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

interface Sample<Args> { args: Args; ack: string }
type SendArgs = Omit<NewPanelRequest, 'key'> & { hostId: HostId; terminal: TermId | null; replyTo: DecimalU64 | null; key: string | null; expected: ActionSession };
type ActArgs = { hostId: HostId; space: string; panel: string; action: ThreadAction; expected: ActionSession };

type DraftArgs = { hostId: HostId; space: string; panel: string; id: DecimalU64 | null; anchor: DiffAnchor | null; text: string; key: string | null; expected: ActionSession };

// The app backend's tests hold its events and commands to the same file.
const contract = JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures/ipc-contract.json'), 'utf8')) as {
  commands: { sendPanelRequest: string; actOnPanelThread: string; savePanelDraft: string };
  panelThreadComments: { thread: { requests: Record<string, unknown>[]; drafts: Record<string, unknown>[] } & Record<string, unknown> };
  panelThreadDrawnAnchors: Record<string, unknown>[];
  savePanelDraftInvoke: Sample<DraftArgs>;
  editPanelDraftInvoke: Sample<DraftArgs>;
  sendDraftsInvoke: Sample<ActArgs>;
  removePanelEntryInvoke: Sample<ActArgs>;
  panelThread: { hostId: string; thread: { requests: Record<string, unknown>[] } & Record<string, unknown> };
  panelThreadRemoved: object;
  panelThreadDone: Record<string, unknown>;
  panelThreadWords: Record<'holds' | 'phases' | 'origins' | 'deliveries' | 'replyKinds', string[]>;
  sendPanelRequestInvoke: Sample<SendArgs>;
  answerPanelRequestInvoke: Sample<SendArgs>;
  sendPanelThreadInvoke: Sample<ActArgs>;
  closePanelRequestInvoke: Sample<ActArgs>;
};
const words = contract.panelThreadWords;

type Handler = (event: { payload: unknown }) => void;
let handler: Handler;
const event = (payload: unknown) => handler({ payload });
const flush = () => new Promise((done) => setTimeout(done));

beforeEach(() => {
  invoke.mockReset();
  listen.mockReset().mockImplementation(async (_name: string, receive: Handler) => {
    handler = receive;
    return () => undefined;
  });
});

/** The stored answer to the invoke `sample` stands for. */
function done(sample: Sample<{ hostId: string }>, id: string | null) {
  event({ ...contract.panelThreadDone, hostId: sample.args.hostId, request: sample.ack, id });
}

function refused(sample: Sample<{ hostId: string }>) {
  event({ kind: 'error', hostId: sample.args.hostId, request: sample.ack, code: 'invalid_request', message: 'No such request.' });
}

it('delivers a thread and its removal to the panel listeners', async () => {
  const port = createTauriPanelPort();
  const heard: PanelsEvent[] = [];
  await port.onPanelsEvent((received) => heard.push(received));
  event(contract.panelThread);
  event(contract.panelThreadRemoved);
  expect(heard).toEqual([contract.panelThread, contract.panelThreadRemoved]);
});

it('reads a thread with each hold and every word the daemon sends', () => {
  const { thread } = contract.panelThread;
  const [request] = thread.requests;
  const [user, agent] = request!['messages'] as object[];
  const parse = (change: object, patch: object = {}) =>
    parsePanelThread({ ...thread, requests: [{ ...request, ...patch }], ...change });

  expect(words.holds).toHaveLength(8);
  for (const hold of words.holds) expect(parse({ hold }).hold).toBe(hold);
  expect(parse({ hold: null, agent: null })).toMatchObject({ hold: null, agent: null });
  for (const phase of words.phases) expect(parse({}, { phase }).requests[0]?.phase).toBe(phase);
  for (const origin of words.origins) expect(parse({}, { origin }).requests[0]?.origin).toBe(origin);
  for (const delivery of words.deliveries) {
    expect(parse({}, { messages: [{ ...user, delivery }] }).requests[0]?.messages[0]).toMatchObject({ delivery });
  }
  for (const kind of words.replyKinds) {
    expect(parse({}, { messages: [{ ...agent, kind, by: null }] }).requests[0]?.messages[0]).toMatchObject({ kind, by: null });
  }

  expect(() => parse({ hold: 'asleep' })).toThrow('panel thread.hold');
  expect(() => parse({}, { phase: 'asleep' })).toThrow('thread request.phase');
  expect(() => parse({}, { id: 3 })).toThrow();
  expect(() => parse({}, { messages: [{ ...user, delivery: 'lost' }] })).toThrow('thread message.delivery');
  expect(() => parsePanelsChanged({ ...contract.panelThread, thread: undefined })).toThrow();
});

it('sends a request and an answer and resolves with the request they belong to', async () => {
  const port = createTauriPanelPort();
  for (const [sample, id, stored] of [
    [contract.sendPanelRequestInvoke, '9007199254740993', '9007199254740993'],
    [contract.answerPanelRequestInvoke, null, '9007199254740993'],
  ] as const) {
    invoke.mockReset().mockResolvedValue(sample.ack);
    const { hostId, space, panel, text, terminal, replyTo, expected } = sample.args;
    const request: NewPanelRequest = {
      space, panel, text,
      ...(terminal === null ? {} : { terminal }),
      ...(replyTo === null ? {} : { replyTo }),
      ...(sample.args.key === null ? {} : { key: sample.args.key }),
      ...(sample.args.worktree === null ? {} : { worktree: sample.args.worktree }),
    };
    const settled = vi.fn();
    const sending = port.sendPanelRequest(hostId, request, expected).then(settled);
    await flush();
    expect(invoke).toHaveBeenCalledExactlyOnceWith(contract.commands.sendPanelRequest, sample.args);
    expect(settled).not.toHaveBeenCalled();
    done(sample, id);
    await sending;
    expect(settled).toHaveBeenCalledExactlyOnceWith({ id: stored, differs: false });
  }
});

it('sends each thread action and resolves once it is stored', async () => {
  const port = createTauriPanelPort();
  for (const sample of [
    contract.sendPanelThreadInvoke, contract.closePanelRequestInvoke,
    contract.sendDraftsInvoke, contract.removePanelEntryInvoke,
  ]) {
    invoke.mockReset().mockResolvedValue(sample.ack);
    const { hostId, space, panel, action, expected } = sample.args;
    const acting = port.actOnPanelThread(hostId, space, panel, action, expected);
    await flush();
    expect(invoke).toHaveBeenCalledExactlyOnceWith(contract.commands.actOnPanelThread, sample.args);
    done(sample, null);
    await expect(acting).resolves.toBeUndefined();
  }
});

it('rejects a send and an action the host refuses, or never enqueued', async () => {
  const port = createTauriPanelPort();
  const sample = contract.sendPanelRequestInvoke;
  const { hostId, space, panel, text, expected } = sample.args;
  invoke.mockResolvedValue(sample.ack);
  const sending = port.sendPanelRequest(hostId, { space, panel, text }, expected);
  const sendRefused = expect(sending).rejects.toThrow('No such request.');
  await flush();
  refused(sample);
  await sendRefused;

  const close = contract.closePanelRequestInvoke;
  invoke.mockResolvedValue(close.ack);
  const acting = port.actOnPanelThread(hostId, space, panel, close.args.action, expected);
  const actionRefused = expect(acting).rejects.toBeInstanceOf(PanelRequestError);
  await flush();
  refused(close);
  await actionRefused;

  invoke.mockRejectedValue('the connection changed; nothing was sent');
  await expect(port.sendPanelRequest(hostId, { space, panel, text }, expected)).rejects.toThrow('nothing was sent');
  await expect(port.actOnPanelThread(hostId, space, panel, close.args.action, expected)).rejects.toThrow('nothing was sent');
});

it('reads the drafts of a thread and the lines a comment is about', () => {
  const { thread } = contract.panelThreadComments;
  const parsed = parsePanelThread(thread);
  const drawnOn = parsed.drafts[0]?.anchor as DiffAnchor;
  expect(parsed).toEqual(thread);
  expect(drawnOn.subject?.label).toBe('acme/widgets#12');
  expect(parsed.requests[0]?.anchor).toMatchObject({ side: 'old', blob: null, subject: null, lost: true });

  const [draft] = thread.drafts;
  const [request] = thread.requests;
  const anchor = draft?.['anchor'] as Record<string, unknown>;
  const parse = (patch: Record<string, unknown>) =>
    parsePanelThread({ ...thread, drafts: [{ ...draft, anchor: { ...anchor, ...patch } }] });
  for (const [patch, name] of [
    [{ type: 'sentence' }, 'type'], [{ side: 'both' }, 'side'], [{ start: '12' }, 'start'], [{ end: 1.5 }, 'end'],
    [{ section: -1 }, 'section'], [{ blob: 7 }, 'blob'], [{ lines: null }, 'lines'], [{ subject: {} }, 'subject'],
    [{ lost: undefined }, 'lost'], [{ lines: [{ text: 'x', changed: true }] }, 'quoted line.cut'],
    [{ about: null }, 'about'], [{ about: { url: 7, said: [], left: 0 } }, 'about.url'], [{ about: { url: null, said: {}, left: 0 } }, 'about.said'],
    [{ about: { url: null, said: [], left: -1 } }, 'about.left'], [{ about: { url: null, said: [{ author: 'ann', text: 'x' }], left: 0 } }, 'review comment.cut'],
  ] as const) expect(() => parse(patch)).toThrow(name);
  expect(drawnOn.about?.said[0]?.author).toBe('ann');
  expect(parsed.requests[0]?.anchor).not.toHaveProperty('about');
  expect(() => parsePanelThread({ ...thread, drafts: undefined })).toThrow('panel thread.drafts');
  expect(() => parsePanelThread({ ...thread, requests: [{ ...request, anchor: undefined }] })).toThrow('thread request.anchor');
});

it('reads comments on a passage and on a part of a diagram', () => {
  const { thread } = contract.panelThreadComments;
  const parse = (anchor: Record<string, unknown>) =>
    parsePanelThread({ ...thread, drafts: [{ ...thread.drafts[0], anchor }] }).drafts[0]!.anchor;
  const [passage, part] = contract.panelThreadDrawnAnchors as [Record<string, unknown>, Record<string, unknown>];
  expect(parse(passage)).toEqual(passage);
  expect(parse({ ...passage, file: 'docs/plan.md' })).toEqual({ ...passage, file: 'docs/plan.md' });
  for (const flag of ['text', 'before', 'after', 'both', 'gap']) {
    const only = { text: true, before: true, after: true, both: true, gap: true, [flag]: false };
    expect(parse({ ...passage, only })).toEqual({ ...passage, only });
  }
  expect(parse({ ...passage, whole: true })).toEqual({ ...passage, whole: true });
  expect(parse({ ...passage, whole: false })).toEqual(passage);
  expect(parse(part)).toEqual(part);
  expect(parse({ ...part, kind: 'group' })).toEqual({ ...part, kind: 'group' });
  for (const [anchor, patch, name] of [
    [passage, { file: undefined }, 'file'], [passage, { start: '41' }, 'start'], [passage, { end: -1 }, 'end'],
    [passage, { text: null }, 'text'], [passage, { cut: 0 }, 'cut'], [passage, { before: undefined }, 'before'],
    [passage, { after: undefined }, 'after'], [passage, { only: undefined }, 'only'], [passage, { only: { text: true, before: true } }, 'only.after'],
    [passage, { only: { text: true, before: true, after: true } }, 'only.both'],
    [passage, { only: { text: true, before: true, after: true, both: true } }, 'only.gap'], [passage, { lost: undefined }, 'lost'],
    [passage, { whole: 'yes' }, 'whole'],
    [part, { kind: 'edge' }, 'kind'], [part, { id: 7 }, 'id'], [part, { text: undefined }, 'text'], [part, { cut: undefined }, 'cut'],
  ] as const) expect(() => parse({ ...anchor, ...patch })).toThrow(`thread draft.anchor.${name}`);
});

it('saves a new draft and an edit and resolves with the draft', async () => {
  const port = createTauriPanelPort();
  for (const [sample, answered] of [
    [contract.savePanelDraftInvoke, '9007199254740995'],
    [contract.editPanelDraftInvoke, '9007199254740995'],
  ] as const) {
    invoke.mockReset().mockResolvedValue(sample.ack);
    const { hostId, space, panel, id, anchor, text, expected } = sample.args;
    const draft: NewPanelDraft = id === null
      ? { space, panel, text, anchor: anchor!, key: sample.args.key! }
      : { space, panel, text, id };
    const settled = vi.fn();
    const saving = port.savePanelDraft(hostId, draft, expected).then(settled);
    await flush();
    expect(invoke).toHaveBeenCalledExactlyOnceWith(contract.commands.savePanelDraft, sample.args);
    expect(settled).not.toHaveBeenCalled();
    done(sample, answered);
    await saving;
    expect(settled).toHaveBeenCalledExactlyOnceWith({ id: answered, differs: false });
  }

  const sample = contract.editPanelDraftInvoke;
  const { hostId, space, panel, id, text, expected } = sample.args;
  invoke.mockReset().mockResolvedValue(sample.ack);
  const saving = expect(port.savePanelDraft(hostId, { space, panel, text, id: id! }, expected)).rejects.toThrow('No such request.');
  await flush();
  refused(sample);
  await saving;
});

it('says when what was sent already has other words', async () => {
  const port = createTauriPanelPort();
  const sample = contract.savePanelDraftInvoke;
  invoke.mockResolvedValue(sample.ack);
  const { hostId, space, panel, anchor, text, key, expected } = sample.args;
  const saving = port.savePanelDraft(hostId, { space, panel, text, anchor: anchor!, key: key! }, expected);
  await flush();
  event({ ...contract.panelThreadDone, hostId, request: sample.ack, id: '7', differs: true });
  await expect(saving).resolves.toEqual({ id: '7', differs: true });
});
