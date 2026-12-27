import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelsEvent, SelectionMutation, WorktreeList } from '../../src/model/panels';
import { loadPanelsEventFixture } from '../support/memoryPanelPort';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const fixture = loadPanelsEventFixture();
const { getKindInvoke } = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
) as { getKindInvoke: { args: { hostId: HostId; hash: string }; ack: string } };
const host = 'host-1' as HostId;
const REVISION = '9007199254740993' as DecimalU64;
const RESULT = '9007199254740993' as DecimalU64;

type Handler = (event: { payload: unknown }) => void;
let handler: Handler | null;
let order: string[];

beforeEach(() => {
  invoke.mockReset();
  listen.mockReset();
  handler = null;
  order = [];
  listen.mockImplementation(async (name: string, h: Handler) => {
    order.push(`listen:${name}`);
    handler = h;
    await new Promise((r) => setTimeout(r, 5));
    order.push('listen-resolved');
    return () => {};
  });
});

function emit(payload: unknown): void {
  if (handler === null) throw new Error('no listener');
  handler({ payload });
}

const panelReply = (request: string, id = 'notes') => ({
  ...fixture.panel,
  request,
  panel: { ...(fixture.panel['panel'] as object), id },
});

describe('createTauriPanelPort', () => {
  it('queues the fixture selection after listening and delivers an early outcome to all listeners', async () => {
    const contract = JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8')) as {
      setSelectionInvoke: { args: SelectionMutation; ack: string };
    };
    const port = createTauriPanelPort();
    const first: PanelsEvent[] = [];
    const second: PanelsEvent[] = [];
    await port.onPanelsEvent((event) => first.push(event));
    await port.onPanelsEvent((event) => second.push(event));
    invoke.mockImplementation(async (command: string) => {
      order.push(`invoke:${command}`);
      emit(fixture.selectionApplied);
      expect(first).toHaveLength(1);
      return contract.setSelectionInvoke.ack;
    });
    await expect(port.setSelection(contract.setSelectionInvoke.args)).resolves.toBe('2');
    expect(invoke).toHaveBeenCalledWith('set_selection', contract.setSelectionInvoke.args);
    expect(order).toEqual(['listen:panels-changed', 'listen-resolved', 'invoke:set_selection']);
    emit(fixture.selectionUnavailable);
    emit({ ...fixture.selectionCleared, space: '/background', nativeSession: '9007199254740993' });
    expect(first).toEqual(second);
    expect(first[0]).toMatchObject({ outcome: 'applied', valueJson: '{"id":18446744073709551615}' });
    expect(first[1]).toMatchObject({ outcome: 'unavailable', code: 'invalid_request', message: "the connection isn't watching that space" });
    expect(first[2]).toMatchObject({ kind: 'selection_cleared', space: '/background', nativeSession: '9007199254740993' });
  });

  it('forwards conditional-clear text unchanged and does not turn invoke failure into a semantic outcome', async () => {
    const port = createTauriPanelPort();
    const seen: PanelsEvent[] = [];
    await port.onPanelsEvent((event) => seen.push(event));
    invoke.mockResolvedValueOnce('7');
    const mutation: SelectionMutation = {
      hostId: host, nativeSession: '1' as DecimalU64, space: '/work', mutation: 'clear-1',
      key: 'selected_issue', valueJson: null, reason: 'cleared',
      expectedJson: '{"id":18446744073709551615,"number":-0.0}',
    };
    await expect(port.setSelection(mutation)).resolves.toBe('7');
    expect(invoke).toHaveBeenLastCalledWith('set_selection', mutation);
    expect(seen).toEqual([]);
    invoke.mockRejectedValueOnce('not connected');
    await expect(port.setSelection(mutation)).rejects.toMatchObject({ code: null, message: 'not connected' });
    expect(seen).toEqual([]);
  });

  it('delivers lists and disconnects to listeners, and no replies', async () => {
    const port = createTauriPanelPort();
    const seen: PanelsEvent[] = [];
    await port.onPanelsEvent((event) => seen.push(event));
    emit(fixture.list);
    emit(fixture.panel);
    emit(fixture.kind);
    emit(fixture.error);
    emit(fixture.disconnected);
    expect(seen.map((event) => event.kind)).toEqual(['list', 'disconnected']);
    expect(order).toEqual(['listen:panels-changed', 'listen-resolved']);
  });

  it('delivers what the host says of the view behind Reviews', async () => {
    const port = createTauriPanelPort();
    const seen: PanelsEvent[] = [];
    await port.onPanelsEvent((event) => seen.push(event));
    emit(fixture.changesReviews);
    expect(seen).toMatchObject([{ kind: 'changes_reviews', reviews: { space: '/work', error: null,
      view: { panel: '@reviews/branch', state: 'untrusted' },
      worktrees: [{ worktree: '/trees/fix-login', view: null, error: { message: 'This worktree is gone.' } }] } }]);
  });

  it('stops delivering after unsubscribe', async () => {
    const port = createTauriPanelPort();
    const seen: PanelsEvent[] = [];
    const stop = await port.onPanelsEvent((event) => seen.push(event));
    stop();
    emit(fixture.push);
    expect(seen).toEqual([]);
  });

  it('resolves a fetch with the reply for its request, registering the listener first', async () => {
    invoke.mockImplementation(async (cmd: string) => {
      order.push(`invoke:${cmd}`);
      queueMicrotask(() => emit(panelReply('9')));
      return '9';
    });
    const port = createTauriPanelPort();
    const content = await port.fetchPanel(host, '/work', 'notes', false);
    expect(content).toMatchObject({ id: 'notes', revision: '12', source: '# Notes\n' });
    expect(order).toEqual(['listen:panels-changed', 'listen-resolved', 'invoke:get_panel']);
    expect(invoke).toHaveBeenCalledWith('get_panel', { hostId: host, space: '/work', panel: 'notes' });
  });

  describe('a file panel whose text comes in parts', () => {
    type Part = { revision: string; source: string; next?: number };
    const REV = '9007199254740993';

    /** Answers each `get_panel` with the next of `parts`; a string is an error's message. */
    function serve(parts: (Part | string | null)[]): void {
      let request = 0;
      invoke.mockImplementation(async () => {
        const id = String(++request);
        const part = parts.shift();
        queueMicrotask(() => {
          if (part === null || part === undefined) return;
          emit(
            typeof part === 'string'
              ? { ...fixture.error, request: id, message: part }
              : { ...fixture.panel, request: id, panel: { ...(fixture.panel['panel'] as object), id: 'plan', ...part } },
          );
        });
        return id;
      });
    }
    const asked = () => invoke.mock.calls.map(([, args]) => (args as { from?: unknown }).from);
    const fetchPlan = () => createTauriPanelPort().fetchPanel(host, '/work', 'plan', false);

    it('asks for one after another and returns the whole text', async () => {
      serve([{ revision: REV, source: 'one ', next: 4 }, { revision: REV, source: 'two ', next: 8 }, { revision: REV, source: 'three' }]);
      const content = await fetchPlan();
      expect(content).toMatchObject({ revision: REV, source: 'one two three' });
      expect(content).not.toHaveProperty('next');
      expect(asked()).toEqual([undefined, { revision: REV, offset: 4 }, { revision: REV, offset: 8 }]);
      const { getPanelPartInvoke } = JSON.parse(
        readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
      ) as { getPanelPartInvoke: { args: { from: object } } };
      expect(Object.keys(getPanelPartInvoke.args)).toEqual(Object.keys(invoke.mock.calls[1]?.[1] as object));
      expect(Object.keys(getPanelPartInvoke.args.from)).toEqual(['revision', 'offset']);
    });

    it('starts over when a save comes between two parts', async () => {
      serve([{ revision: '7', source: 'old ', next: 4 }, { revision: '8', source: 'new ', next: 4 }, { revision: '8', source: 'text' }]);
      await expect(fetchPlan()).resolves.toMatchObject({ revision: '8', source: 'new text' });
      expect(asked()).toEqual([undefined, { revision: '7', offset: 4 }, { revision: '8', offset: 4 }]);
    });

    it('fails without a part of the text when the panel closes or the host goes', async () => {
      serve([{ revision: '7', source: 'one ', next: 4 }, 'the panel was closed']);
      await expect(fetchPlan()).rejects.toMatchObject({ message: 'the panel was closed' });
      invoke.mockReset();
      serve([{ revision: '7', source: 'one ', next: 4 }, null]);
      const cut = fetchPlan();
      await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
      await new Promise((r) => setTimeout(r, 0));
      emit(fixture.disconnected);
      await expect(cut).rejects.toMatchObject({ message: 'The host disconnected.' });
    });

    it('refuses a next part that is no further on', async () => {
      serve([{ revision: '7', source: 'one ', next: 4 }, { revision: '7', source: '', next: 4 }]);
      await expect(fetchPlan()).rejects.toMatchObject({ message: 'The host sent an unexpected reply.' });
    });

    /** Requests answered by hand: the n-th request has the ID n. */
    function byHand(): { asked: () => string[]; reply: (request: number, panel: string, part: Part) => void } {
      let request = 0;
      invoke.mockImplementation(async () => String(++request));
      return {
        asked: () =>
          invoke.mock.calls.map(([, args]) => {
            const { panel, from } = args as { panel: string; from?: { offset: number } };
            return from === undefined ? panel : `${panel}+${from.offset}`;
          }),
        reply: (id, panel, part) =>
          emit({ ...fixture.panel, request: String(id), panel: { ...(fixture.panel['panel'] as object), id: panel, ...part } }),
      };
    }
    const settle = () => new Promise((r) => setTimeout(r, 10));

    it('stops before its next part once a newer fetch waits, and takes one place meanwhile', async () => {
      const { asked, reply } = byHand();
      const port = createTauriPanelPort();
      const fetch = (panel: string) => port.fetchPanel(host, '/work', panel, false);
      const fetches = [fetch('plan')];
      const ended = [fetches[0]?.catch((error: unknown) => error)];
      await settle();
      for (let n = 0; n < 4; n += 1) {
        const newer = fetch('plan');
        fetches.push(newer);
        ended.push(newer.catch((error: unknown) => error));
      }
      const others = ['a', 'b', 'c'].map(fetch);
      await settle();
      expect(asked()).toEqual(['plan', 'a', 'b', 'c']);
      reply(1, 'plan', { revision: '7', source: 'old ', next: 4 });
      await settle();
      expect(asked()).toEqual(['plan', 'a', 'b', 'c', 'plan']);
      for (const end of ended.slice(0, 4)) expect(await end).toMatchObject({ code: 'superseded' });
      reply(5, 'plan', { revision: '8', source: 'new ', next: 4 });
      await settle();
      expect(asked().at(-1)).toBe('plan+4');
      reply(6, 'plan', { revision: '8', source: 'text' });
      await expect(fetches[4]).resolves.toMatchObject({ source: 'new text' });
      ['a', 'b', 'c'].forEach((panel, n) => reply(n + 2, panel, { revision: '1', source: panel }));
      await expect(Promise.all(others)).resolves.toHaveLength(3);
    });

    it('stops before its next part once nobody wants it', async () => {
      const { asked, reply } = byHand();
      const controller = new AbortController();
      const fetch = createTauriPanelPort().fetchPanel(host, '/work', 'plan', false, controller.signal);
      const ended = fetch.catch((error: unknown) => error);
      await settle();
      controller.abort();
      reply(1, 'plan', { revision: '7', source: 'one ', next: 4 });
      expect(await ended).toMatchObject({ code: 'superseded' });
      await settle();
      expect(asked()).toEqual(['plan']);
    });

    it.each([
      ['asks for no part after the 30 s', { revision: '7', source: 'one ', next: 4 }, 'No reply from the host within 30 s.'],
      ["keeps the host's own error after the 30 s", 'the panel was closed', 'the panel was closed'],
      ['says that the host disconnected after the 30 s', 'disconnect', 'The host disconnected.'],
    ])('%s', async (_, answer, message) => {
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
      try {
        // The answer comes while the first request is still being sent, which takes 31 s.
        invoke.mockImplementation(async () => {
          await new Promise((r) => setTimeout(r, 31_000));
          if (answer === 'disconnect') emit(fixture.disconnected);
          else if (typeof answer === 'string') emit({ ...fixture.error, request: '1', message: answer });
          else emit({ ...fixture.panel, request: '1', panel: { ...(fixture.panel['panel'] as object), id: 'plan', ...answer } });
          return '1';
        });
        const failed = fetchPlan().catch((error: unknown) => error);
        await vi.advanceTimersByTimeAsync(100_000);
        expect(await failed).toMatchObject({ message });
        expect(invoke).toHaveBeenCalledTimes(1);
      } finally {
        vi.useRealTimers();
      }
    });

    it('gives all parts together 30 s', async () => {
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
      try {
        serve([{ revision: '7', source: 'one ', next: 4 }, null]);
        const inner = invoke.getMockImplementation();
        invoke.mockImplementation(async (...args: unknown[]) => {
          await new Promise((r) => setTimeout(r, 20_000));
          return (inner as (...args: unknown[]) => Promise<string>)(...args);
        });
        const failed = fetchPlan().catch((error: unknown) => error);
        await vi.advanceTimersByTimeAsync(5 + 20_000 + 20_000 + 1_000);
        expect(await failed).toMatchObject({ message: 'No reply from the host within 30 s.' });
      } finally {
        vi.useRealTimers();
      }
    });
  });

  it('rejects a fetch with the host error and with an invoke failure', async () => {
    invoke.mockImplementationOnce(async () => {
      queueMicrotask(() => emit(fixture.error));
      return '10';
    });
    const port = createTauriPanelPort();
    await expect(port.fetchPanel(host, '/work', 'gone', false)).rejects.toMatchObject({
      code: 'unknown_panel',
      message: 'the space has no panel gone',
    });
    invoke.mockRejectedValueOnce('not connected');
    await expect(port.fetchPanel(host, '/work', 'x', false)).rejects.toMatchObject({
      code: null,
      message: 'not connected',
    });
  });

  it('a disconnect rejects the fetches in flight', async () => {
    invoke.mockResolvedValue('11');
    const port = createTauriPanelPort();
    const fetch = port.fetchPanel(host, '/work', 'notes', false);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalled());
    await Promise.resolve();
    emit(fixture.disconnected);
    await expect(fetch).rejects.toMatchObject({ message: 'The host disconnected.' });
  });

  it('closePanel invokes close_panel and resolves on closed', async () => {
    invoke.mockImplementation(async (cmd: string) => {
      order.push(`invoke:${cmd}`);
      queueMicrotask(() => emit(fixture.closed));
      return '11';
    });
    const port = createTauriPanelPort();
    await expect(port.closePanel(host, '/work', 'notes', REVISION)).resolves.toBeUndefined();
    expect(order).toEqual(['listen:panels-changed', 'listen-resolved', 'invoke:close_panel']);
    expect(invoke).toHaveBeenCalledWith('close_panel', {
      hostId: host,
      space: '/work',
      panel: 'notes',
      revision: REVISION,
    });
  });

  it('closePanel sends the revision', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() => emit(fixture.closed));
      return '11';
    });
    const port = createTauriPanelPort();
    await port.closePanel(host, '/work', 'notes', '12' as DecimalU64);
    expect(invoke).toHaveBeenCalledWith(
      'close_panel',
      expect.objectContaining({ revision: '12' }),
    );
  });

  it('delivers space_plugins to listeners, parsed', async () => {
    const port = createTauriPanelPort();
    const seen: PanelsEvent[] = [];
    await port.onPanelsEvent((event) => seen.push(event));
    emit(fixture.spacePlugins);
    emit(fixture.created);
    emit(fixture.settingSaved);
    expect(seen.map((event) => event.kind)).toEqual(['space_plugins']);
    const [first] = seen;
    if (first?.kind !== 'space_plugins') throw new Error('space_plugins');
    expect(first.plugins.settings.values.get('gh.state')).toBe('open');
  });

  it('delivers an append to listeners without matching it to a request', async () => {
    const port = createTauriPanelPort();
    const seen: PanelsEvent[] = [];
    await port.onPanelsEvent((event) => seen.push(event));
    emit(fixture.append);
    expect(seen).toHaveLength(1);
    expect(seen[0]).toMatchObject({ kind: 'append', panel: 'log', resultId: '9007199254740993', fromSeq: '9007199254740995' });
  });

  it('createAndPlace invokes create_and_place and resolves with the panel ID', async () => {
    invoke.mockImplementation(async (cmd: string) => {
      order.push(`invoke:${cmd}`);
      queueMicrotask(() => emit(fixture.created));
      return '18';
    });
    const port = createTauriPanelPort();
    await expect(
      port.createAndPlace(host, '/work', 'gh@1/prs', { state: 'open' }, 'Pull requests', null),
    ).resolves.toBe('panel-3');
    expect(order).toEqual(['listen:panels-changed', 'listen-resolved', 'invoke:create_and_place']);
    expect(invoke).toHaveBeenCalledWith('create_and_place', {
      hostId: host,
      space: '/work',
      plugin: 'gh@1/prs',
      params: { state: 'open' },
      title: 'Pull requests',
      tile: null,
    });
  });

  it('openFile invokes open_file and resolves with the panel ID', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() => emit(fixture.created));
      return '18';
    });
    await expect(createTauriPanelPort().openFile(host, '/work', 'docs/plan.md', 't1')).resolves.toBe('panel-3');
    expect(invoke).toHaveBeenCalledWith('open_file', {
      hostId: host, space: '/work', path: 'docs/plan.md', tile: 't1',
    });
  });

  it('listFiles invokes list_files and resolves with the files', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() => emit(fixture.files));
      return '20';
    });
    await expect(createTauriPanelPort().listFiles(host, '/work')).resolves.toEqual({
      files: ['README.md', 'docs/plan.md'], truncated: true,
    });
    expect(invoke).toHaveBeenCalledWith('list_files', { hostId: host, space: '/work' });
  });

  it('listFiles sends one listing at a time to a host', async () => {
    let request = 20;
    invoke.mockImplementation(async () => String(request++));
    const answer = (id: string, space: string, files: string[]) =>
      emit({ ...fixture.files, request: id, space, files });
    const sent = () => invoke.mock.calls.filter(([command]) => command === 'list_files').map(([, args]) => args);
    const port = createTauriPanelPort();
    const first = port.listFiles(host, '/work');
    const again = port.listFiles(host, '/work');
    const other = port.listFiles(host, '/other');
    await vi.waitFor(() => expect(sent()).toEqual([{ hostId: host, space: '/work' }]));
    await new Promise((done) => setTimeout(done, 0));
    expect(sent()).toHaveLength(1);
    answer('20', '/work', ['a.md']);
    await expect(first).resolves.toEqual({ files: ['a.md'], truncated: true });
    await expect(again).resolves.toEqual({ files: ['a.md'], truncated: true });
    await vi.waitFor(() => expect(sent()).toHaveLength(2));
    await new Promise((done) => setTimeout(done, 0));
    emit({ ...fixture.error, request: '21', code: 'invalid_request', message: 'no' });
    await expect(other).rejects.toMatchObject({ code: 'invalid_request' });
    // A listing that ended, refused or not, isn't shared.
    const fresh = port.listFiles(host, '/other');
    await vi.waitFor(() => expect(sent()).toHaveLength(3));
    await new Promise((done) => setTimeout(done, 0));
    answer('22', '/other', ['b.md']);
    await expect(fresh).resolves.toEqual({ files: ['b.md'], truncated: true });
  });

  it('asks for a permalink as the contract says, one question at a time', async () => {
    const contract = JSON.parse(
      readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
    ) as { getSnippetInvoke: { args: Record<string, string> } };
    const { space, panel, url } = contract.getSnippetInvoke.args;
    let request = 22;
    invoke.mockImplementation(async () => String(++request));
    const port = createTauriPanelPort();
    const first = port.fetchSnippet(host, space!, panel!, url!);
    const second = port.fetchSnippet(host, space!, panel!, url!);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    expect(invoke).toHaveBeenLastCalledWith('get_snippet', { ...contract.getSnippetInvoke.args, hostId: host });
    emit(fixture.snippet);
    await expect(first).resolves.toEqual(fixture.snippet.result);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
    emit({ ...fixture.snippet, request: '24' });
    await expect(second).resolves.toEqual(fixture.snippet.result);
  });

  it('asks about worktrees as the contract says', async () => {
    const contract = JSON.parse(
      readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
    ) as Record<'listWorktreesInvoke' | 'countWorktreeInvoke' | 'chooseWorktreeInvoke', { args: Record<string, string> }>;
    let request = 24;
    invoke.mockImplementation(async () => String(++request));
    const port = createTauriPanelPort();
    const { space, panel, path } = contract.countWorktreeInvoke.args;

    const list = port.listWorktrees(host, space!);
    await vi.waitFor(() => expect(invoke).toHaveBeenLastCalledWith('list_worktrees', { ...contract.listWorktreesInvoke.args, hostId: host }));
    const count = port.countWorktree(host, space!, panel!, path!, true);
    await vi.waitFor(() => expect(invoke).toHaveBeenLastCalledWith('count_worktree', { ...contract.countWorktreeInvoke.args, hostId: host }));
    const choice = port.chooseWorktree(host, space!, panel!, null);
    await vi.waitFor(() => expect(invoke).toHaveBeenLastCalledWith('choose_worktree', { ...contract.chooseWorktreeInvoke.args, hostId: host }));
    emit(fixture.worktrees);
    emit(fixture.worktreeCount);
    emit(fixture.worktreeChosen);
    const { worktrees, leftOut } = fixture.worktrees.result as unknown as WorktreeList;
    await expect(list).resolves.toEqual({ worktrees, leftOut });
    await expect(count).resolves.toEqual(fixture.worktreeCount.result);
    await expect(choice).rejects.toMatchObject({ code: 'changes_failed', message: 'This worktree is gone. Choose another one.' });
  });

  describe('a file at the base', () => {
    type Result = Record<string, unknown>;
    const text = (blob: string, part: string, next?: number): Result => ({ type: 'text', blob, part, next });
    const contract = JSON.parse(
      readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
    ) as Record<'getFileBaseInvoke' | 'getFileBasePartInvoke', { args: Record<string, unknown> }>;
    const reply = (id: string, result: Result) => emit({ ...fixture.fileBase, request: id, result });
    const asked = () => invoke.mock.calls.filter(([command]) => command === 'get_file_base').map(([, args]) => args);
    const never = new AbortController().signal;
    const at = { path: 'docs/plan.md', base: 'origin/main', commit: '9c'.repeat(20) };

    /** Answers each `get_file_base` with the next of `results`. */
    function serve(results: Result[]): void {
      let request = 0;
      invoke.mockImplementation(async () => {
        const id = String(++request);
        const result = results.shift();
        if (result !== undefined) queueMicrotask(() => reply(id, result));
        return id;
      });
    }

    it('is asked for as the contract says, and is read whole', async () => {
      const blob = '1f'.repeat(20);
      serve([{ type: 'same' }, text(blob, '# Plan\n', 1_046_000), text(blob, 'more')]);
      const port = createTauriPanelPort();
      await expect(port.fetchFileBase(host, '/work', 'plan', blob, never)).resolves.toEqual({
        ...at, version: { type: 'same' },
      });
      await expect(port.fetchFileBase(host, '/work', 'plan', null, never)).resolves.toEqual({
        ...at, version: { type: 'text', blob, text: '# Plan\nmore' },
      });
      expect(asked()).toEqual([
        { ...contract.getFileBaseInvoke.args, hostId: host },
        { ...contract.getFileBaseInvoke.args, hostId: host, known: null },
        { ...contract.getFileBasePartInvoke.args, hostId: host },
      ]);
    });

    it('starts over when the base moves between two parts', async () => {
      serve([text('1a', 'old ', 4), text('2b', 'new ', 4), text('2b', 'text')]);
      const found = await createTauriPanelPort().fetchFileBase(host, '/work', 'plan', '0f', never);
      expect(found.version).toEqual({ type: 'text', blob: '2b', text: 'new text' });
      expect(asked().map((args) => (args as { from: unknown }).from)).toEqual([
        null, { blob: '1a', offset: 4 }, { blob: '2b', offset: 4 },
      ]);
      serve([text('1a', 'old ', 4), { type: 'absent' }]);
      const gone = await createTauriPanelPort().fetchFileBase(host, '/work', 'plan', null, never);
      expect(gone.version).toEqual({ type: 'absent' });
    });

    it('is refused when a part leads nowhere', async () => {
      serve([text('1a', 'old ', 4), text('1a', '', 4)]);
      await expect(createTauriPanelPort().fetchFileBase(host, '/work', 'plan', null, never)).rejects.toMatchObject({
        message: 'The host sent an unexpected reply.',
      });
    });

    it('says why it cannot be shown', async () => {
      invoke.mockImplementation(async () => {
        queueMicrotask(() => emit(fixture.fileBaseProblem));
        return '22';
      });
      await expect(createTauriPanelPort().fetchFileBase(host, '/work', 'plan', null, never)).resolves.toEqual({
        path: 'docs/plan.md',
        base: null,
        commit: null,
        version: { type: 'problem', code: 'changes_failed', message: "This folder isn't in a git repository." },
      });
    });

    it('is asked for one at a time, and not at all once nobody waits', async () => {
      serve([]);
      const port = createTauriPanelPort();
      const first = port.fetchFileBase(host, '/work', 'plan', null, never);
      const left = new AbortController();
      const second = port.fetchFileBase(host, '/work', 'notes', null, left.signal);
      const third = port.fetchFileBase(host, '/work', 'todo', null, never);
      const settled = Promise.allSettled([first, second, third]);
      await vi.waitFor(() => expect(asked()).toHaveLength(1));
      left.abort();
      await new Promise((done) => setTimeout(done, 0));
      expect(asked()).toHaveLength(1);
      emit({ ...fixture.error, request: '1', code: 'unknown_panel', message: 'no' });
      await vi.waitFor(() => expect(asked()).toHaveLength(2));
      expect(asked()[1]).toMatchObject({ panel: 'todo' });
      await new Promise((done) => setTimeout(done, 0));
      reply('2', { type: 'absent' });
      expect(await settled).toMatchObject([
        { status: 'rejected', reason: { code: 'unknown_panel' } },
        { status: 'rejected' },
        { status: 'fulfilled', value: { version: { type: 'absent' } } },
      ]);
    });

    it('ends at once when its caller leaves, queued or asked, and the next one still waits for the host', async () => {
      serve([]);
      const port = createTauriPanelPort();
      const [gone, queued] = [new AbortController(), new AbortController()];
      const first = port.fetchFileBase(host, '/work', 'plan', null, gone.signal);
      const second = port.fetchFileBase(host, '/work', 'notes', null, queued.signal);
      await vi.waitFor(() => expect(asked()).toHaveLength(1));
      queued.abort();
      await expect(second).rejects.toMatchObject({ code: 'superseded' });
      gone.abort();
      await expect(first).rejects.toMatchObject({ code: 'superseded' });
      await expect(port.fetchFileBase(host, '/work', 'plan', null, gone.signal)).rejects.toMatchObject({ code: 'superseded' });

      const third = port.fetchFileBase(host, '/work', 'todo', null, never);
      await new Promise((done) => setTimeout(done, 0));
      expect(asked()).toHaveLength(1);
      // The first text goes on, but nobody wants the rest of it.
      reply('1', text('1a', 'old ', 4));
      await vi.waitFor(() => expect(asked()).toHaveLength(2));
      expect(asked()[1]).toMatchObject({ panel: 'todo', from: null });
      await new Promise((done) => setTimeout(done, 0));
      reply('2', { type: 'absent' });
      await expect(third).resolves.toMatchObject({ version: { type: 'absent' } });
    });
  });

  it('createAndPlace rejects with the daemon code of a refusal', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() =>
        emit({ ...fixture.error, request: '18', code: 'panel_limit', message: 'the space already has 100 panels' }),
      );
      return '18';
    });
    const port = createTauriPanelPort();
    await expect(port.createAndPlace(host, '/work', 'gh@1/prs', {}, null, null)).rejects.toMatchObject({
      code: 'panel_limit',
    });
  });

  it('saveSetting invokes save_setting and resolves with the approval', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() => emit(fixture.settingSaved));
      return '19';
    });
    const port = createTauriPanelPort();
    await expect(port.saveSetting(host, '/work', 'gh.state', 'closed', 'open')).resolves.toEqual({
      approved: false,
    });
    expect(invoke).toHaveBeenCalledWith('save_setting', {
      hostId: host,
      space: '/work',
      key: 'gh.state',
      value: 'closed',
      expected: 'open',
    });
  });

  it('saveSetting rejects with setting_conflict and read_only', async () => {
    const port = createTauriPanelPort();
    for (const code of ['setting_conflict', 'read_only']) {
      invoke.mockImplementationOnce(async () => {
        queueMicrotask(() => emit({ ...fixture.error, request: '19', code, message: 'no' }));
        return '19';
      });
      await expect(port.saveSetting(host, '/work', 'gh.state', 'closed', null)).rejects.toMatchObject({ code });
    }
  });

  it('createAndPlace rejects when the invoke fails or the host disconnects meanwhile', async () => {
    const port = createTauriPanelPort();
    invoke.mockRejectedValueOnce('not connected');
    await expect(port.createAndPlace(host, '/work', 'gh@1/prs', {}, null, null)).rejects.toMatchObject({
      code: null,
      message: 'not connected',
    });
    invoke.mockImplementationOnce(async () => {
      emit(fixture.disconnected);
      return '20';
    });
    await expect(port.saveSetting(host, '/work', 'gh.state', 'x', null)).rejects.toMatchObject({
      message: 'The host disconnected.',
    });
  });

  it('reopenPanel invokes reopen_panel and waits for reopened', async () => {
    let answered = false;
    invoke.mockImplementation(async (cmd: string) => {
      order.push(`invoke:${cmd}`);
      queueMicrotask(() => {
        answered = true;
        emit(fixture.reopened);
      });
      return '13';
    });
    const port = createTauriPanelPort();
    await expect(port.reopenPanel(host, '/work', 'old', 'main')).resolves.toBeUndefined();
    expect(answered).toBe(true);
    expect(order).toEqual(['listen:panels-changed', 'listen-resolved', 'invoke:reopen_panel']);
    expect(invoke).toHaveBeenCalledWith('reopen_panel', {
      hostId: host,
      space: '/work',
      panel: 'old',
      tile: 'main',
    });
    await port.reopenPanel(host, '/work', 'old', null);
    expect(invoke).toHaveBeenLastCalledWith('reopen_panel', {
      hostId: host,
      space: '/work',
      panel: 'old',
      tile: null,
    });
  });

  it('pinPanel invokes pin_panel and resolves on pinned', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() => emit(fixture.pinned));
      return '12';
    });
    const port = createTauriPanelPort();
    await expect(port.pinPanel(host, '/work', 'notes')).resolves.toBeUndefined();
    expect(invoke).toHaveBeenCalledWith('pin_panel', { hostId: host, space: '/work', panel: 'notes' });
  });

  it("pinPanel rejects with the daemon's error", async () => {
    invoke.mockImplementationOnce(async () => {
      queueMicrotask(() => emit(fixture.error));
      return '10';
    });
    const port = createTauriPanelPort();
    await expect(port.pinPanel(host, '/work', 'gone')).rejects.toMatchObject({
      code: 'unknown_panel',
      message: 'the space has no panel gone',
    });
    invoke.mockRejectedValueOnce('not connected');
    await expect(port.closePanel(host, '/work', 'x', REVISION)).rejects.toMatchObject({
      code: null,
      message: 'not connected',
    });
  });

  it('a disconnect between invoke and reply rejects', async () => {
    invoke.mockResolvedValue('11');
    const port = createTauriPanelPort();
    const closing = port.closePanel(host, '/work', 'notes', REVISION);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalled());
    await Promise.resolve();
    emit(fixture.disconnected);
    await expect(closing).rejects.toMatchObject({ message: 'The host disconnected.' });
  });

  it('a disconnect while the invoke is out rejects without waiting for a reply', async () => {
    let answer: (id: string) => void = () => undefined;
    invoke.mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          answer = resolve;
        }),
    );
    const port = createTauriPanelPort();
    const closing = port.closePanel(host, '/work', 'notes', REVISION);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalled());
    emit(fixture.disconnected);
    answer('11');
    await expect(closing).rejects.toMatchObject({ message: 'The host disconnected.' });
  });

  it('caps_in_flight_get_panel_at_four', async () => {
    let next = 100;
    invoke.mockImplementation(async () => String(next++));
    const port = createTauriPanelPort();
    const fetches = Array.from({ length: 9 }, (_, n) => port.fetchPanel(host, '/work', `p${n}`, false));
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(4));
    await new Promise((r) => setTimeout(r, 10));
    expect(invoke).toHaveBeenCalledTimes(4);
    for (let n = 0; n < 9; n += 1) {
      const request = String(100 + n);
      await vi.waitFor(() => expect(invoke.mock.calls.length).toBeGreaterThan(n));
      await new Promise((r) => setTimeout(r, 0));
      emit(panelReply(request, `p${n}`));
      expect(invoke.mock.calls.length).toBeLessThanOrEqual(Math.min(9, n + 1 + 4));
    }
    await Promise.all(fetches);
    expect(invoke).toHaveBeenCalledTimes(9);
  });

  it('reportRender sends the report and resolves true', async () => {
    invoke.mockResolvedValue(undefined);
    const port = createTauriPanelPort();
    const report = {
      space: '/work',
      panel: 'notes',
      revision: '12' as DecimalU64,
      status: 'rendered' as const,
      error: null,
    };
    await expect(port.reportRender(host, report)).resolves.toBe(true);
    expect(invoke).toHaveBeenCalledWith('report_render', { hostId: host, report });
  });

  it('reportRender resolves false on a rejection', async () => {
    invoke.mockRejectedValue('not connected');
    const port = createTauriPanelPort();
    await expect(
      port.reportRender(host, { space: '/w', panel: 'p', revision: '1' as DecimalU64, status: 'rendered', error: null }),
    ).resolves.toBe(false);
  });

  describe('an invoke that returns after its host disconnected', () => {
    function deferredInvokes() {
      const held = new Map<string, (id: string) => void>();
      invoke.mockImplementation(
        (_cmd: string, args: { panel: string }) =>
          new Promise<string>((resolve) => {
            held.set(args.panel, resolve);
          }),
      );
      return held;
    }

    it('neither replaces the new session wait nor takes its reply', async () => {
      const held = deferredInvokes();
      const port = createTauriPanelPort();
      const old = port.fetchPanel(host, '/work', 'old-panel', false);
      const oldSettled = old.then(
        (c) => c,
        (e: unknown) => e,
      );
      await vi.waitFor(() => expect(held.has('old-panel')).toBe(true));

      emit(fixture.disconnected);
      const current = port.fetchPanel(host, '/work', 'new-panel', false);
      await vi.waitFor(() => expect(held.has('new-panel')).toBe(true));
      held.get('new-panel')?.('9');
      await new Promise((r) => setTimeout(r, 0));

      held.get('old-panel')?.('9');
      expect(await oldSettled).toMatchObject({ message: 'The host disconnected.' });

      emit(panelReply('9', 'new-panel'));
      await expect(current).resolves.toMatchObject({ id: 'new-panel' });
    });

    it('frees its slot, so the queue keeps moving', async () => {
      const held = deferredInvokes();
      const port = createTauriPanelPort();
      const stale = Array.from({ length: 4 }, (_, n) => port.fetchPanel(host, '/work', `old${n}`, false));
      const settled = stale.map((f) => f.catch((e: unknown) => e));
      await vi.waitFor(() => expect(held.size).toBe(4));
      emit(fixture.disconnected);
      const fresh = Array.from({ length: 5 }, (_, n) => port.fetchPanel(host, '/work', `new${n}`, false));
      for (let n = 0; n < 4; n += 1) held.get(`old${n}`)?.(String(n + 1));
      await Promise.all(settled);
      await vi.waitFor(() => expect(held.size).toBeGreaterThan(4));
      for (let n = 0; n < 5; n += 1) {
        await vi.waitFor(() => expect(held.has(`new${n}`)).toBe(true));
        held.get(`new${n}`)?.(String(100 + n));
        await new Promise((r) => setTimeout(r, 0));
        emit(panelReply(String(100 + n), `new${n}`));
      }
      await expect(Promise.all(fresh)).resolves.toHaveLength(5);
    });

    it('leaves a normal disconnect and reconnect working', async () => {
      invoke.mockResolvedValue('3');
      const port = createTauriPanelPort();
      const cut = port.fetchPanel(host, '/work', 'a', false);
      await vi.waitFor(() => expect(invoke).toHaveBeenCalled());
      await new Promise((r) => setTimeout(r, 0));
      emit(fixture.disconnected);
      await expect(cut).rejects.toMatchObject({ message: 'The host disconnected.' });

      const again = port.fetchPanel(host, '/work', 'a', false);
      await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
      await new Promise((r) => setTimeout(r, 0));
      emit(panelReply('3', 'a'));
      await expect(again).resolves.toMatchObject({ id: 'a' });
    });
  });

  describe('data panels', () => {
    it('delivers an exact target generation separately from the producing generation', async () => {
      const port = createTauriPanelPort();
      const seen: PanelsEvent[] = [];
      await port.onPanelsEvent((event) => seen.push(event));
      emit(fixture.plugins);

      const [event] = seen;
      if (event?.kind !== 'list') throw new Error('a list');
      const retained = event.list.panels.find((panel) => panel.id === 'retained');
      expect(retained?.plugin?.announcement).toMatchObject({
        generation: '4',
        targetGeneration: '18446744073709551615',
        mark: 'stale',
      });
    });

    it('fetchResult invokes get_panel_result with the result ID and resolves with the result', async () => {
      invoke.mockImplementation(async () => {
        queueMicrotask(() => emit(fixture.result));
        return '14';
      });
      const port = createTauriPanelPort();
      const result = await port.fetchResult(host, '/work', 'prs', RESULT, true);
      expect(result).toMatchObject({ panel: 'prs', resultId: RESULT, kindHash: null });
      expect(invoke).toHaveBeenCalledWith('get_panel_result', {
        hostId: host,
        space: '/work',
        panel: 'prs',
        resultId: RESULT,
      });
    });

    it('keeps at most 4 result requests unanswered per host, apart from panel fetches', async () => {
      const ids = new Map<string, string>();
      invoke.mockImplementation(async (cmd: string, args: { panel: string }) => {
        ids.set(`${cmd}:${args.panel}`, String(ids.size + 20));
        return String(ids.size + 19);
      });
      const port = createTauriPanelPort();
      const results = Array.from({ length: 6 }, (_, n) =>
        port.fetchResult(host, '/work', `r${n}`, RESULT, false),
      );
      port.fetchPanel(host, '/work', 'doc', false).catch(() => undefined);
      await vi.waitFor(() => expect(ids.has('get_panel:doc')).toBe(true));
      await vi.waitFor(() =>
        expect([...ids.keys()].filter((key) => key.startsWith('get_panel_result:'))).toHaveLength(4),
      );
      await new Promise((r) => setTimeout(r, 10));
      expect([...ids.keys()].filter((key) => key.startsWith('get_panel_result:'))).toHaveLength(4);
      emit(fixture.disconnected);
      await expect(Promise.allSettled(results)).resolves.toHaveLength(6);
    });

    it('a result_gone refusal rejects with its code', async () => {
      invoke.mockImplementationOnce(async () => {
        queueMicrotask(() => emit({ ...fixture.error, request: '14', code: 'result_gone' }));
        return '14';
      });
      const port = createTauriPanelPort();
      await expect(port.fetchResult(host, '/work', 'prs', RESULT, false)).rejects.toMatchObject({
        code: 'result_gone',
      });
    });

    it('fetchExecutionManifest invokes get_execution_manifest and resolves with the manifest', async () => {
      invoke.mockImplementation(async () => {
        queueMicrotask(() => emit(fixture.manifest));
        return '15';
      });
      const port = createTauriPanelPort();
      const manifest = await port.fetchExecutionManifest(host, '/work', 'prs');
      expect(manifest).toMatchObject({ panel: 'prs', manifestHash: 'cd'.repeat(32), approved: false });
      expect(invoke).toHaveBeenCalledWith('get_execution_manifest', {
        hostId: host,
        space: '/work',
        panel: 'prs',
      });
    });

    it('approvePanel sends the hash it was given and resolves on approved', async () => {
      invoke.mockImplementation(async () => {
        queueMicrotask(() => emit(fixture.approved));
        return '16';
      });
      const port = createTauriPanelPort();
      await expect(port.approvePanel(host, '/work', 'prs', 'cd'.repeat(32))).resolves.toBeUndefined();
      expect(invoke).toHaveBeenCalledWith('approve_panel', {
        hostId: host,
        space: '/work',
        panel: 'prs',
        manifestHash: 'cd'.repeat(32),
      });
    });

    it('approvePanel rejects with manifest_changed', async () => {
      invoke.mockImplementationOnce(async () => {
        queueMicrotask(() => emit({ ...fixture.error, request: '16', code: 'manifest_changed' }));
        return '16';
      });
      const port = createTauriPanelPort();
      await expect(port.approvePanel(host, '/work', 'prs', 'cd'.repeat(32))).rejects.toMatchObject({
        code: 'manifest_changed',
      });
    });
  });

  describe('kind definitions', () => {
    const { args, ack } = getKindInvoke;

    it('listens before invoking get_kind and matches the early reply to its decimal ACK', async () => {
      invoke.mockImplementationOnce(async (command: string) => {
        order.push(`invoke:${command}`);
        emit(fixture.kind);
        return ack;
      });
      const port = createTauriPanelPort();
      await expect(port.fetchKind(args.hostId, args.hash)).resolves.toEqual({
        version: 1, title: 'Issues', record: 'combine/log@1', view: {},
      });
      expect(invoke).toHaveBeenCalledExactlyOnceWith('get_kind', args);
      expect(order).toEqual(['listen:panels-changed', 'listen-resolved', 'invoke:get_kind']);
    });

    it.each([true, false])('validates matched kind payloads with early reply = %s', async (early) => {
      const port = createTauriPanelPort();
      for (const [payload, message] of [
        [{ hash: undefined }, 'the kind definition reply is invalid'],
        [{ hash: 'EF'.repeat(32) }, 'the kind definition reply is invalid'],
        [{ definitionJson: undefined }, 'the kind definition reply is invalid'],
        [{ definitionJson: { view: {} } }, 'the kind definition reply is invalid'],
        [{ definitionJson: 'not JSON: private text' }, 'the kind definition reply is invalid'],
        [{ definitionJson: 'null' }, 'the kind definition reply is invalid'],
        [{ definitionJson: '[]' }, 'the kind definition reply is invalid'],
        [{ definitionJson: '1' }, 'the kind definition reply is invalid'],
        // The hash mismatch must be diagnosed before trying to parse the foreign text.
        [{ hash: 'ab'.repeat(32), definitionJson: 'not JSON: private text' }, 'the kind reply did not match the requested hash'],
      ] as const) {
        const reply = { ...fixture.kind, ...payload };
        invoke.mockClear();
        invoke.mockImplementationOnce(async () => {
          if (early) emit(reply);
          return ack;
        });
        const rejected = expect(port.fetchKind(args.hostId, args.hash)).rejects.toMatchObject({
          code: null,
          message,
        });
        if (!early) {
          await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
          emit(reply);
        }
        await rejected;
      }
    });

    it('passes through a daemon refusal and rejects a numeric ACK', async () => {
      const port = createTauriPanelPort();
      invoke.mockImplementationOnce(async () => {
        emit(fixture.kindError);
        return '21';
      });
      await expect(port.fetchKind(args.hostId, args.hash)).rejects.toMatchObject({
        code: 'invalid_request',
        message: 'the kind definition is not available',
      });
      invoke.mockResolvedValueOnce(1);
      await expect(port.fetchKind(args.hostId, args.hash)).rejects.toMatchObject({
        code: null,
        message: 'expected a decimal u64 string, got number',
      });
    });

    it('drops early replies on disconnect and a late ACK cannot take a new session reply', async () => {
      const port = createTauriPanelPort();
      let oldAck!: (id: string) => void;
      let newAck!: (id: string) => void;
      invoke.mockImplementationOnce(() => new Promise<string>((resolve) => { oldAck = resolve; }));
      const old = expect(port.fetchKind(args.hostId, args.hash)).rejects.toMatchObject({
        message: 'The host disconnected.',
      });
      await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
      emit({ ...fixture.kind, definitionJson: '{"retired":true}' });
      emit(fixture.disconnected);

      invoke.mockImplementationOnce(() => new Promise<string>((resolve) => { newAck = resolve; }));
      const current = port.fetchKind(args.hostId, args.hash);
      const observed = vi.fn();
      void current.then(observed, observed);
      await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
      newAck(ack);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(observed).not.toHaveBeenCalled();

      oldAck(ack);
      await old;
      emit(fixture.kind);
      await expect(current).resolves.toMatchObject({ title: 'Issues' });
    });

    it('rejects an acknowledged kind request when its host disconnects', async () => {
      invoke.mockResolvedValueOnce(ack);
      const port = createTauriPanelPort();
      const pending = expect(port.fetchKind(args.hostId, args.hash)).rejects.toMatchObject({
        message: 'The host disconnected.',
      });
      await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
      emit(fixture.disconnected);
      await pending;
    });
  });
});
