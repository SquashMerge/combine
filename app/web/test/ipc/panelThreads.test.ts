import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import { type DecimalU64, type HostId, type TermId } from '../../src/model/ids';
import { type NewPanelRequest, type ThreadAction, parsePanelThread } from '../../src/model/panelThreads';
import { type PanelsEvent, PanelRequestError, parsePanelsChanged } from '../../src/model/panels';
import type { ActionSession } from '../../src/model/terminalActions';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

interface Sample<Args> { args: Args; ack: string }
type SendArgs = NewPanelRequest & { hostId: HostId; terminal: TermId | null; replyTo: DecimalU64 | null; expected: ActionSession };
type ActArgs = { hostId: HostId; space: string; panel: string; action: ThreadAction; expected: ActionSession };

// The app backend's tests hold its events and commands to the same file.
const contract = JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures/ipc-contract.json'), 'utf8')) as {
  commands: { sendPanelRequest: string; actOnPanelThread: string };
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
    };
    const settled = vi.fn();
    const sending = port.sendPanelRequest(hostId, request, expected).then(settled);
    await flush();
    expect(invoke).toHaveBeenCalledExactlyOnceWith(contract.commands.sendPanelRequest, sample.args);
    expect(settled).not.toHaveBeenCalled();
    done(sample, id);
    await sending;
    expect(settled).toHaveBeenCalledExactlyOnceWith(stored);
  }
});

it('sends each thread action and resolves once it is stored', async () => {
  const port = createTauriPanelPort();
  for (const sample of [contract.sendPanelThreadInvoke, contract.closePanelRequestInvoke]) {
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
