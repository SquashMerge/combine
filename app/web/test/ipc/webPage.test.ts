import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, expect, it, vi } from 'vitest';
import * as names from '../../src/ipc/names';
import { createTauriWebPagePort } from '../../src/ipc/webPage';
import type { OpenedPage, PageDecision, PagePlace, PageTheme, WebPageEvent } from '../../src/model/webPage';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const contract = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
) as {
  commands: Record<string, string>;
  webPageEvent: string;
  openPageInvoke: { args: OpenedPage & { place: PagePlace; visible: boolean } };
  webPageEvents: WebPageEvent[];
  decidePageInvokes: PageDecision[];
  pageThemeInvoke: { args: { theme: PageTheme } };
};

beforeEach(() => {
  vi.clearAllMocks();
  invoke.mockResolvedValue(null);
});

it('calls the commands of the shared ipc contract, each with the page and the tile’s number', async () => {
  const { place, visible, ...page } = contract.openPageInvoke.args;
  const { hostId, space, panel } = page;
  const port = createTauriWebPagePort();
  const wider = { ...page, title: 'Board' };
  await port.open(wider, place, visible);
  await port.place(wider, place);
  await port.show(wider, false);
  await port.reload(wider);
  await port.drop(wider);
  await port.clearData(wider);
  await port.focus(wider);
  await port.focusApp();
  await port.unfocus(wider, 4);
  await port.theme(contract.pageThemeInvoke.args.theme);
  await port.selection(hostId, space, { issue: '{"id":1}' }, 9);
  await port.watch(3);
  const problem = { why: 'refused', text: 'no' } as const;
  await port.acted(wider, 4, 5, problem);
  await port.acted(wider, 4, 6, null);
  await port.appUsed();
  await port.stopDrive(wider);
  for (const decision of contract.decidePageInvokes) await port.decide(wider, decision);
  const { commands } = contract;
  expect(invoke.mock.calls).toEqual([
    [commands['openPage'], contract.openPageInvoke.args],
    [commands['placePage'], { ...page, place }],
    [commands['showPage'], { ...page, visible: false }],
    [commands['reloadPage'], page],
    [commands['dropPage'], page],
    [commands['clearPageData'], { hostId, space, panel }],
    [commands['focusPage'], page],
    [commands['focusApp']],
    [commands['unfocusPage'], { ...page, view: 4 }],
    [commands['pageTheme'], contract.pageThemeInvoke.args],
    [commands['pageSelection'], { hostId, space, values: { issue: '{"id":1}' }, number: 9 }],
    [commands['pageWatch'], { number: 3 }],
    [commands['pageActed'], { ...page, view: 4, call: 5, problem }],
    [commands['pageActed'], { ...page, view: 4, call: 6, problem: null }],
    [commands['appUsed']],
    [commands['stopPageDrive'], { hostId, space, panel }],
    ...contract.decidePageInvokes.map((decision) => [commands['decidePage'], { ...page, decision }]),
  ]);
});

it('says why a page’s data is still there', async () => {
  invoke.mockRejectedValue('could not write stores.json');
  const { hostId, space, panel } = contract.openPageInvoke.args;
  const cleared = createTauriWebPagePort().clearData({ hostId, space, panel });
  await expect(cleared).rejects.toBe('could not write stores.json');
});

it('hands on every event of the contract, and nothing it can’t read', async () => {
  const unlisten = vi.fn();
  listen.mockResolvedValue(unlisten);
  const heard = vi.fn();
  const invalid = vi.fn();
  expect(await createTauriWebPagePort().onEvent(heard, invalid)).toBe(unlisten);
  expect(names.WEB_PAGE_EVENT).toBe(contract.webPageEvent);
  expect(listen.mock.calls[0]![0]).toBe(contract.webPageEvent);
  const say = listen.mock.calls[0]![1] as (event: { payload: unknown }) => void;
  for (const payload of contract.webPageEvents) say({ payload });
  expect(heard.mock.calls.map(([event]) => event as unknown)).toEqual(contract.webPageEvents);
  expect(invalid).not.toHaveBeenCalled();

  const [first] = contract.webPageEvents;
  const bad: unknown[] = [
    null,
    { ...first, hostId: 'x' },
    { ...first, opened: -1 },
    { ...first, event: { type: 'other' } },
    { ...first, event: { type: 'loaded' } },
    { ...first, event: { type: 'loaded', version: 'v2', unsandboxed: 'yes' } },
    { ...first, event: { type: 'hangs', hangs: 'yes' } },
    { ...first, event: { type: 'decided' } },
    { ...first, event: { type: 'driven' } },
    { ...first, event: { type: 'unsettled' } },
    { ...first, event: { type: 'select', view: 4, call: 5, key: 'issue' } },
    { ...first, event: { type: 'select', view: 4, key: 'issue', valueJson: null } },
    { ...first, event: { type: 'failed', problem: { type: 'not_supported', why: { type: 'mood' } } } },
    { ...first, event: { type: 'console', line: { level: 'loud', text: '', source: null, line: null } } },
  ];
  for (const payload of bad) say({ payload });
  expect(heard).toHaveBeenCalledTimes(contract.webPageEvents.length);
  expect(invalid).toHaveBeenCalledTimes(bad.length);
});
