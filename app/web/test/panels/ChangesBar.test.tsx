import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import {
  type PanelSummary, PanelRequestError, type ResultChanges, type ScalarValue, type SettingsListing,
} from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import type { PageAttempts } from '../../src/panels/laterPages';
import { keepTypedBase } from '../../src/panels/panelViewMemory';
import { file } from '../support/diffPanel';
import { CHANGES_PANEL, DIFF_KIND, changesAnnouncement, changesPage, changesSummary } from '../support/localChanges';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;
const SPACE = '/work';
const NATIVE = '7' as DecimalU64;

const settings = (base?: ScalarValue): SettingsListing => ({
  state: 'loaded', values: new Map(base === undefined ? [] : [['git.base', base]]), reason: null,
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  keepTypedBase(HOST, SPACE, CHANGES_PANEL, null);
});

function mount(first: { summary: PanelSummary; settings?: SettingsListing | null; connected?: boolean }) {
  const port = new MemoryPanelPort();
  let shown = { settings: settings() as SettingsListing | null, connected: true, missing: false, ...first };
  const pageAttempts: PageAttempts = {
    canAuto: () => false, startAuto: () => false, startButton: () => true, isLive: () => true,
    currentFirstPage: () => shown.summary.plugin?.announcement ?? null,
  } as unknown as PageAttempts;
  const element = () => {
    const props: DataPanelProps = {
      hostId: HOST, space: SPACE, panelId: CHANGES_PANEL, focused: false, session: 1, nativeSession: NATIVE, port,
      pageAttempts, connected: shown.connected, settings: shown.settings, storedView: null, now: () => 2_000,
      entry: shown.missing ? { kind: 'missing' } : { kind: 'listed', summary: shown.summary },
    };
    return <DataPanel {...props} />;
  };
  const rendered = render(element());
  return {
    port,
    unmount: () => rendered.unmount(),
    show(next: Partial<typeof shown>) {
      shown = { ...shown, ...next };
      rendered.rerender(element());
    },
    async pull(records: JsonObject[], truncated = false) {
      await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(0));
      const send = port.resultSends.at(-1)!;
      await act(async () => send.resolve(changesPage(SPACE, send.resultId, records, truncated)));
      await act(async () => port.kindSends.at(-1)?.resolve(DIFF_KIND));
    },
  };
}

async function drawn(changes: Partial<ResultChanges> = {}, base?: ScalarValue, records = [file(1, 5)], truncated = false) {
  const panel = mount({ summary: changesSummary(changesAnnouncement('10', changes)), settings: settings(base) });
  await panel.pull(records, truncated);
  return panel;
}

const failed = (code: string, message: string): PanelSummary => {
  const summary = changesSummary(null, { state: 'failed', error: { code, message } as PanelSummary['error'] });
  return { ...summary, plugin: { ...summary.plugin!, failedGeneration: '1' as DecimalU64 } };
};

const bar = () => screen.getByTestId('changes-bar');
const base = () => within(bar()).getByRole('button', { name: /^Compared with/ });
const details = () => bar().querySelector('.changes-details')?.textContent;
const item = (name: string | RegExp) => screen.getByRole('menuitemradio', { name });
const off = (element: HTMLElement) => element.getAttribute('aria-disabled') === 'true';
const field = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'Compare with a branch, tag or commit' });

function openDialog(typed?: string) {
  fireEvent.click(base());
  fireEvent.click(item('Another branch or commit…'));
  if (typed !== undefined) fireEvent.change(field(), { target: { value: typed } });
}

describe('the bar says what is compared', () => {
  it.each<[string, Partial<ResultChanges>, ScalarValue | undefined, string, string]>([
    ['automatic', {}, undefined, 'origin/main', '1a2b3c4'],
    ['automatic, saved as empty', {}, '', 'origin/main', '1a2b3c4'],
    ['automatic with only the last commit to go by', { base: 'HEAD' }, undefined, 'the last commit', '1a2b3c4'],
    ['last commit', { base: 'HEAD' }, 'HEAD', 'the last commit', '1a2b3c4'],
    ['a typed branch', { base: 'release/2' }, 'release/2', 'release/2', '1a2b3c4'],
    ['no commit yet', { base: 'HEAD', commit: null }, undefined, 'the last commit', 'no commit yet'],
    ['a merge', { doing: 'merge', conflicts: 2 }, undefined, 'origin/main', '1a2b3c4 · Merge under way, 2 conflicts'],
    ['one conflict', { doing: 'rebase', conflicts: 1 }, undefined, 'origin/main', '1a2b3c4 · Rebase under way, 1 conflict'],
    ['a cherry-pick', { doing: 'cherry_pick' }, undefined, 'origin/main', '1a2b3c4 · Cherry-pick under way'],
    ['a revert', { doing: 'revert' }, undefined, 'origin/main', '1a2b3c4 · Revert under way'],
    ['conflicts alone', { conflicts: 3 }, undefined, 'origin/main', '1a2b3c4 · 3 conflicts'],
    ['files left out', { newFilesLeftOut: 1204 }, undefined, 'origin/main', '1a2b3c4 · 1,204 new files not shown'],
    ['one left out', { newFilesLeftOut: 1 }, undefined, 'origin/main', '1a2b3c4 · 1 new file not shown'],
  ])('%s', async (_name, changes, value, name, said) => {
    await drawn(changes, value);
    expect(base().textContent).toBe(`Compared with ${name}`);
    expect(details()).toBe(said);
    expect(bar().querySelector('[aria-live], [role="status"]')).toBeNull();
  });

  it('nothing changed, under the bar', async () => {
    await drawn({}, undefined, []);
    expect(details()).toBe('1a2b3c4');
    // The panel's stylesheet pads it as a direct child.
    expect(screen.getByText('No changed files.').parentElement!.className).toBe('data-panel-content');
  });

  it('files cut for their number, in place of the note about records', async () => {
    await drawn({}, undefined, [file(1, 5), file(2, 5)], true);
    expect(details()).toBe('1a2b3c4 · Only the first 2 files are shown');
    expect(screen.queryByText(/Showing the first/)).toBeNull();
  });

  it('before the first result', () => {
    mount({ summary: changesSummary(null) });
    expect(base().textContent).toBe('Compared with where the branch began');
    expect(details()).toBeUndefined();
    expect(within(bar()).queryByRole('button', { name: 'Refresh' })).toBeNull();
  });

  it('not on a pull request Diff panel, nor where the daemon has no such panel', async () => {
    const summary = changesSummary(changesAnnouncement('10'));
    const panel = mount({ summary: { ...summary, plugin: { ...summary.plugin!, reference: 'github@1/pr-diff' } } });
    await panel.pull([file(1, 5)]);
    expect(screen.queryByTestId('changes-bar')).toBeNull();
    panel.show({ summary: failed('plugin_missing', 'not installed') });
    expect(screen.getByText('Plugin missing')).toBeTruthy();
    expect(screen.queryByTestId('changes-bar')).toBeNull();
  });
});

describe('a base is chosen and saved', () => {
  it('each entry of the menu, with the value shown as expected', async () => {
    const panel = await drawn();
    base().focus();
    fireEvent.click(base());
    expect(document.activeElement).toBe(item(/automatic/));
    expect(screen.getAllByRole('menuitemradio').map((each) => [each.textContent, each.getAttribute('aria-checked')])).toEqual([
      ['Where the branch began (automatic)', 'true'],
      ['Last commit (uncommitted changes only)', 'false'],
      ['Another branch or commit…', 'false'],
    ]);
    fireEvent.click(item(/Last commit/));
    expect(panel.port.saves).toMatchObject([{ hostId: HOST, space: SPACE, key: 'git.base', value: 'HEAD', expected: null }]);
    await act(async () => panel.port.saves[0]!.resolve({ approved: true }));
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(base());
    // The host hasn't listed the settings again yet: the choice shows, and is what the next one expects.
    expect(base().textContent).toBe('Compared with the last commit');

    openDialog('  release/2 ');
    fireEvent.click(screen.getByRole('button', { name: 'Compare' }));
    expect(panel.port.saves[1]).toMatchObject({ value: 'release/2', expected: 'HEAD' });
    await act(async () => panel.port.saves[1]!.resolve({ approved: true }));
    panel.show({ settings: settings('release/2') });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(base().textContent).toBe('Compared with release/2');

    fireEvent.click(base());
    expect(document.activeElement).toBe(item('Another branch or commit…'));
    fireEvent.click(item(/automatic/));
    expect(panel.port.saves[2]).toMatchObject({ value: '', expected: 'release/2' });
  });

  it('nothing for the choice that already holds', async () => {
    const panel = await drawn();
    fireEvent.click(base());
    fireEvent.click(item(/automatic/));
    expect(panel.port.saves).toEqual([]);
    expect(screen.queryByRole('menu')).toBeNull();
  });

  it('with the keyboard', async () => {
    await drawn();
    fireEvent.click(base());
    fireEvent.keyDown(document.activeElement!, { key: 'ArrowUp' });
    await waitFor(() => expect(document.activeElement).toBe(item('Another branch or commit…')));
    fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' });
    fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' });
    await waitFor(() => expect(document.activeElement).toBe(item(/Last commit/)));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(base());
    openDialog();
    expect(document.activeElement).toBe(field());
    fireEvent.keyDown(field(), { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(base());
  });

  it('a press elsewhere closes the menu and leaves the focus there', async () => {
    await drawn();
    const elsewhere = document.body.appendChild(document.createElement('button'));
    fireEvent.click(base());
    fireEvent.pointerDown(elsewhere);
    fireEvent.mouseDown(elsewhere);
    elsewhere.focus();
    fireEvent.click(elsewhere);
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(elsewhere);
    elsewhere.remove();
  });

  it('a conflict says so and shows the newer value', async () => {
    const panel = await drawn();
    fireEvent.click(base());
    fireEvent.click(item(/Last commit/));
    await act(async () => panel.port.saves[0]!.reject(new PanelRequestError('setting_conflict', 'changed')));
    expect(screen.getByRole('alert').textContent).toBe("The base was changed elsewhere, so yours wasn't saved.");
    panel.show({ settings: settings('release/2') });
    expect(base().textContent).toBe('Compared with release/2');
    expect(screen.getByRole('alert').textContent)
      .toBe("The base was changed elsewhere, so yours wasn't saved. It is now release/2.");
    fireEvent.click(base());
    fireEvent.click(item(/Last commit/));
    expect(panel.port.saves[1]).toMatchObject({ value: 'HEAD', expected: 'release/2' });
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('a refused save keeps what was typed and gives the reason', async () => {
    const panel = await drawn();
    openDialog('release/2');
    fireEvent.submit(screen.getByRole('dialog'));
    await act(async () => panel.port.saves[0]!.reject(new PanelRequestError('read_only', "Combine can't write here")));
    expect(field().value).toBe('release/2');
    expect(screen.getByRole('alert').textContent).toBe("Couldn't change what is compared: Combine can't write here");
    expect(base().textContent).toBe('Compared with origin/main');
    fireEvent.submit(screen.getByRole('dialog'));
    expect(panel.port.saves).toHaveLength(2);
  });

  it('an empty name saves nothing', async () => {
    const panel = await drawn();
    openDialog('   ');
    expect(off(screen.getByRole('button', { name: 'Compare' }))).toBe(true);
    fireEvent.submit(screen.getByRole('dialog'));
    expect(panel.port.saves).toEqual([]);
  });

  it.each<[string, { connected?: boolean; settings?: SettingsListing | null }, string]>([
    ['offline', { connected: false, settings: null }, "This host isn't connected"],
    ['settings not listed', { settings: null }, "Reading the space's settings…"],
    ['settings loading', { settings: { state: 'loading', values: new Map(), reason: null } }, "Reading the space's settings…"],
    ['settings unusable', { settings: { state: 'unusable', values: new Map(), reason: 'line 3 is not JSON' } },
      "The space's settings can't be used: line 3 is not JSON"],
  ])('off, with the reason: %s', async (_name, state, reason) => {
    const panel = await drawn();
    openDialog('release/2');
    panel.show(state);
    expect(field().value).toBe('release/2');
    fireEvent.submit(screen.getByRole('dialog'));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(off(base())).toBe(true);
    expect(document.getElementById(base().getAttribute('aria-describedby')!)!.textContent).toBe(reason);
    fireEvent.click(base());
    expect(screen.queryByRole('menu')).toBeNull();
    expect(panel.port.saves).toEqual([]);
  });
});

describe('a wrong base can be put right', () => {
  it.each([
    ['an unknown base', 'failed', 'There is no branch or commit "gone" here.', 'gone'],
    ['a base that is no name', 'invalid_params', `"--output=x" isn't a branch or commit.`, '--output=x'],
    ['a setting that is no text', 'invalid_params', "5 isn't a branch or commit.", 5],
  ])('%s', async (_name, code, message, value) => {
    const panel = mount({ summary: failed(code, message), settings: settings(value) });
    expect(screen.getByText(message)).toBeTruthy();
    expect(base().textContent).toBe(`Compared with ${value}`);
    fireEvent.click(base());
    fireEvent.click(item('Another branch or commit…'));
    expect(field().value).toBe(String(value));
    fireEvent.change(field(), { target: { value: 'main' } });
    fireEvent.submit(screen.getByRole('dialog'));
    expect(panel.port.saves).toMatchObject([{ value: 'main', expected: value }]);
  });
});

describe('Refresh', () => {
  it('reads at once, and says why when it can\'t', async () => {
    const panel = await drawn();
    const refresh = within(bar()).getByRole('button', { name: 'Refresh' });
    refresh.focus();
    fireEvent.click(refresh);
    expect(panel.port.refreshRequests).toMatchObject([{ panel: CHANGES_PANEL, resultId: '10', provenance: 'gesture' }]);
    await act(async () => panel.port.refreshRequests[0]!.reject(new PanelRequestError('busy', 'The host is busy')));
    expect(screen.getByRole('alert').textContent).toBe("Couldn't refresh: The host is busy");
    expect(document.activeElement).toBe(refresh);
    panel.show({ connected: false, settings: null });
    fireEvent.click(refresh);
    expect(panel.port.refreshRequests).toHaveLength(1);
  });
});

const reject = async (run: (error: PanelRequestError) => void, code = 'busy', message = 'The host is busy') => {
  await act(async () => run(new PanelRequestError(code, message)));
};
const resolve = async (run: (answer: { approved: boolean }) => void) => {
  await act(async () => run({ approved: true }));
};
const alerts = () => screen.queryAllByRole('alert').map((each) => each.textContent);
const refreshButton = () => within(bar()).getByRole('button', { name: 'Refresh' });
/** A newer result of the folder, drawn. */
async function newer(panel: Awaited<ReturnType<typeof drawn>>, id: string, changes: Partial<ResultChanges> = {}) {
  panel.show({ summary: changesSummary(changesAnnouncement(id, changes)) });
  await panel.pull([file(1, 5)]);
}
const choose = (name: RegExp) => {
  fireEvent.click(base());
  fireEvent.click(item(name));
};

describe('what the bar says goes with what it was about', () => {
  it('a refused refresh is said until a newer result, and a new press', async () => {
    const panel = await drawn();
    fireEvent.click(refreshButton());
    await reject(panel.port.refreshRequests[0]!.reject);
    expect(alerts()).toEqual(["Couldn't refresh: The host is busy"]);
    fireEvent.click(refreshButton());
    expect(alerts()).toEqual([]);
    await reject(panel.port.refreshRequests[1]!.reject);
    await newer(panel, '20');
    expect(alerts()).toEqual([]);
  });

  it('a refresh a newer result called off says nothing', async () => {
    const panel = await drawn();
    fireEvent.click(refreshButton());
    await newer(panel, '20');
    await reject(panel.port.refreshRequests[0]!.reject, 'busy', 'The panel refresh was cancelled.');
    expect(alerts()).toEqual([]);
  });

  it('the old base\'s details don\'t stand beside a new one', async () => {
    const panel = await drawn({ doing: 'merge' });
    panel.show({ settings: settings('release/2') });
    expect(base().textContent).toBe('Compared with release/2');
    expect(details()).toBeUndefined();
  });

  it('a saved value gives way to the next listing', async () => {
    const panel = await drawn();
    choose(/Last commit/);
    await resolve(panel.port.saves[0]!.resolve);
    panel.show({ settings: settings('theirs') });
    expect(base().textContent).toBe('Compared with theirs');
  });

  it('a listing that came before the answer is what holds', async () => {
    const panel = await drawn();
    choose(/Last commit/);
    panel.show({ settings: settings('theirs') });
    await resolve(panel.port.saves[0]!.resolve);
    expect(base().textContent).toBe('Compared with theirs');
  });

  it('a conflict names the value that replaced yours, until that changes or the menu opens', async () => {
    const panel = await drawn();
    choose(/Last commit/);
    await reject(panel.port.saves[0]!.reject, 'setting_conflict');
    panel.show({ connected: false, settings: null });
    expect(alerts()).toEqual(["The base was changed elsewhere, so yours wasn't saved."]);
    panel.show({ connected: true, settings: settings('other') });
    expect(alerts()).toEqual(["The base was changed elsewhere, so yours wasn't saved. It is now other."]);
    panel.show({ settings: settings('fourth') });
    expect(alerts()).toEqual([]);
    choose(/Last commit/);
    await reject(panel.port.saves[1]!.reject, 'setting_conflict');
    fireEvent.click(base());
    expect(alerts()).toEqual([]);
  });

  it('the dialog expects the value it opened over, and after a conflict the newer one', async () => {
    const panel = await drawn();
    openDialog('mine');
    panel.show({ settings: settings('theirs') });
    fireEvent.submit(screen.getByRole('dialog'));
    expect(panel.port.saves[0]).toMatchObject({ value: 'mine', expected: null });
    await reject(panel.port.saves[0]!.reject, 'setting_conflict');
    fireEvent.submit(screen.getByRole('dialog'));
    expect(panel.port.saves[1]).toMatchObject({ value: 'mine', expected: 'theirs' });
  });

  it('the dialog and its text come back with the panel, without taking the focus', async () => {
    const first = await drawn();
    openDialog('release/2');
    first.unmount();
    await drawn();
    expect(field().value).toBe('release/2');
    expect(document.activeElement).toBe(document.body);
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    cleanup();
    const last = await drawn();
    expect(screen.queryByRole('dialog')).toBeNull();
    // A panel made again under the same ID isn't this one.
    openDialog('release/3');
    last.show({ missing: true });
    last.show({ missing: false });
    expect(bar()).toBeTruthy();
    expect(screen.queryByRole('dialog')).toBeNull();
  });
});

describe('the bar keeps the focus and the keys', () => {
  it('goes to Retry when a read fails and Refresh gives way', async () => {
    const panel = await drawn();
    refreshButton().focus();
    panel.show({ summary: failed('failed', 'There is no branch or commit "gone" here.') });
    expect(within(bar()).queryByRole('button', { name: 'Refresh' })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Retry' }));
  });

  it('closes a menu that can no longer be used', async () => {
    const panel = await drawn();
    fireEvent.click(base());
    panel.show({ connected: false });
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(base());
  });

  it('closes the menu on Tab, and keeps its Escape from the app', async () => {
    await drawn();
    fireEvent.click(base());
    fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
    expect(screen.queryByRole('menu')).toBeNull();
    fireEvent.click(base());
    const heard = vi.fn();
    document.addEventListener('keydown', heard);
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    document.removeEventListener('keydown', heard);
    expect(heard).not.toHaveBeenCalled();
  });

  it('leaves the focus elsewhere when a save closes the dialog, and makes one save at a time', async () => {
    const panel = await drawn();
    openDialog('mine');
    fireEvent.submit(screen.getByRole('dialog'));
    fireEvent.submit(screen.getByRole('dialog'));
    expect(panel.port.saves).toHaveLength(1);
    const elsewhere = document.body.appendChild(document.createElement('button'));
    elsewhere.focus();
    await resolve(panel.port.saves[0]!.resolve);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(elsewhere);
    elsewhere.remove();
  });
});

/** The drawn result, then a run that failed with it kept. */
const failedOver = (id: string) => {
  const summary = changesSummary(changesAnnouncement(id), {
    state: 'failed', error: { code: 'failed', message: 'git took too long' } as PanelSummary['error'],
  });
  return { ...summary, plugin: { ...summary.plugin!, failedGeneration: '1' as DecimalU64 } };
};
const retryButton = () => screen.getByRole('button', { name: 'Retry' });

describe('Refresh while it reads, and Retry as it goes', () => {
  it('says it is reading, and a second press starts nothing', async () => {
    const panel = await drawn();
    fireEvent.click(refreshButton());
    await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));
    const reading = within(bar()).getByRole('button', { name: 'Reading…' });
    expect(off(reading)).toBe(true);
    fireEvent.click(reading);
    expect(panel.port.refreshRequests).toHaveLength(1);
    await newer(panel, '20');
    expect(off(refreshButton())).toBe(false);
  });

  it('can be pressed again after the host ignored a press', async () => {
    const panel = await drawn();
    fireEvent.click(refreshButton());
    await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'ignored' }));
    fireEvent.click(refreshButton());
    expect(panel.port.refreshRequests).toHaveLength(2);
  });

  it('gives way to Retry beside a kept result, and takes the focus back from it', async () => {
    const panel = await drawn();
    refreshButton().focus();
    panel.show({ summary: failedOver('10') });
    expect(within(bar()).queryByRole('button', { name: 'Refresh' })).toBeNull();
    expect(document.activeElement).toBe(retryButton());
    panel.show({ summary: changesSummary(changesAnnouncement('10')) });
    expect(document.activeElement).toBe(refreshButton());
  });

  it('gives the focus to the base when Retry goes before there is a result', async () => {
    const panel = mount({ summary: failed('failed', 'This folder is not in a git repository.') });
    retryButton().focus();
    panel.show({ summary: changesSummary(changesAnnouncement('10')) });
    expect(document.activeElement).toBe(base());
  });

  it('takes a second choice only once the first is saved', async () => {
    const panel = await drawn();
    choose(/Last commit/);
    fireEvent.click(item(/automatic/));
    fireEvent.click(item(/Last commit/));
    expect(panel.port.saves).toHaveLength(1);
  });

  it('says nothing of the first files while a later page is still to come', async () => {
    const announcement = { ...changesAnnouncement('10'), laterPages: ['11' as DecimalU64] };
    const panel = mount({ summary: changesSummary(announcement) });
    await panel.pull([file(1, 5)], true);
    expect(details()).toBe('1a2b3c4');
  });

  it('shows the details of a base whose name holds a direction mark', async () => {
    await drawn({ base: 'release 2', doing: 'merge' }, 'release\u200e2');
    expect(details()).toBe('1a2b3c4 · Merge under way');
    expect(base().textContent).toBe('Compared with release 2');
  });
});

describe('back to automatic', () => {
  it('drops the named base\'s name and details until the new result', async () => {
    const panel = await drawn({ base: 'release/2', doing: 'merge' }, 'release/2');
    panel.show({ settings: settings('') });
    expect(base().textContent).toBe('Compared with where the branch began');
    expect(details()).toBeUndefined();
    await newer(panel, '20');
    expect(base().textContent).toBe('Compared with origin/main');
    expect(details()).toBe('1a2b3c4');
  });
});

describe('nothing is being read, and no old base is named', () => {
  it('when the press was called off before an answer', async () => {
    const panel = await drawn();
    fireEvent.click(refreshButton());
    // The same result, for a newer target: the press no longer speaks for what is offered.
    const next = { ...changesAnnouncement('10'), targetGeneration: '2' as DecimalU64 };
    panel.show({ summary: changesSummary(next) });
    await reject(panel.port.refreshRequests[0]!.reject, 'busy', 'The panel refresh was cancelled.');
    expect(off(refreshButton())).toBe(false);
    expect(alerts()).toEqual([]);
  });

  it('when the newer result fails to load, before or after a press', async () => {
    const panel = await drawn();
    fireEvent.click(refreshButton());
    await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));
    panel.show({ summary: changesSummary(changesAnnouncement('20')) });
    await waitFor(() => expect(panel.port.resultSends.at(-1)!.resultId).toBe('20'));
    await reject(panel.port.resultSends.at(-1)!.reject);
    expect(off(refreshButton())).toBe(false);
    fireEvent.click(refreshButton());
    await act(async () => {});
    expect(panel.port.refreshRequests).toHaveLength(1);
    expect(off(refreshButton())).toBe(false);
  });

  it('after a second named base that was never read', async () => {
    const panel = await drawn({ base: 'release/2', doing: 'merge' }, 'release/2');
    panel.show({ settings: settings('gone') });
    panel.show({ settings: settings('') });
    expect(base().textContent).toBe('Compared with where the branch began');
    expect(details()).toBeUndefined();
  });
});
