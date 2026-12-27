import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseDecimalU64 } from '../../src/model/ids';
import { type DetailView, type ExecutionManifest, PanelRequestError } from '../../src/model/panels';
import { sheetLines } from '../../src/model/approval';
import { DetailModal } from '../../src/shell/DetailModal';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { shippedManifest } from '../support/shippedManifest';
import { HOST_A } from '../support/snapshots';
import { FakeResizeObserver } from '../support/terminalDom';

const SPACE = '/work/app';
const TYPES = ['pr-detail', 'checks', 'diff'] as const;
const NAMES = ['Detail', 'Checks', 'Diff'];
const TITLES = ['Pull request detail', 'Checks', 'Diff'];
const handle = (at: number) => `@detail/2/${at}`;
const hashOf = (at: number) => `${at + 1}`.repeat(64);

type Given = Parameters<typeof shippedManifest>[2];
const manifestOf = (at: number, given: Given = {}, hash = hashOf(at)): ExecutionManifest =>
  ({ ...shippedManifest('github', TYPES[at]!, { space: SPACE, panel: handle(at), ...given }), manifestHash: hash });

function viewOf(at: number, state: DetailView['state'], title = TITLES[at]!, type: string = TYPES[at]!): DetailView {
  return {
    panel: handle(at), title, state, error: null,
    plugin: { reference: `github@2/${type}`, kind: { id: `combine/${type}`, hash: 'ab'.repeat(32) }, manifestHash: hashOf(at), refresh: null, announcement: null },
  };
}

function open(states: DetailView['state'][] = ['untrusted', 'untrusted', 'untrusted'], views = states.map((state, at) => viewOf(at, state))) {
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  const port = new MemoryPanelPort();
  const close = vi.fn();
  const modal = (views: readonly DetailView[]) => <DetailModal scope={{ hostId: HOST_A, nativeSession: parseDecimalU64('1'), space: SPACE }} port={port}
    views={views} claim={() => true} onClose={close}
    names={{ host: 'build-mini', panel: (id) => (id === 'prs' ? 'Pull request' : null), type: () => null, spaces: [SPACE] }} />;
  const rendered = render(modal(views));
  return { port, close, unmount: rendered.unmount, update: (views: readonly DetailView[]) => rendered.rerender(modal(views)) };
}

const review = () => fireEvent.click(screen.getByRole('button', { name: 'Review and approve' }));
const sheet = () => screen.getByRole('dialog', { name: /^Approve / });
const noSheet = () => expect(screen.queryByRole('dialog', { name: /^Approve / })).toBeNull();
const press = (name: string) => fireEvent.click(within(sheet()).getByRole('button', { name }));
const heading = () => within(sheet()).getByRole('heading', { level: 2 }).textContent;
const alerts = () => within(sheet()).queryAllByRole('alert').map((line) => line.textContent);
const button = (name: string) => within(sheet()).queryByRole<HTMLButtonElement>('button', { name });
const approvals = (port: MemoryPanelPort) => port.actions.map((action) => {
  if (action.kind !== 'approve') throw new Error(action.kind);
  return [action.panel, action.manifestHash];
});
const settle = (step: () => void) => act(async () => step());

/** Opens the sheet on all three tabs and answers what each would run. */
async function ready(given: Given = {}) {
  const popup = open();
  review();
  await settle(() => popup.port.manifestSends.forEach((send, at) => send.resolve(manifestOf(at, given))));
  return popup;
}

afterEach(() => { vi.unstubAllGlobals(); });

describe('one approval for the tabs of a popup', () => {
  it('none approved: says once what all three may do, names them, and approves each with the hash shown', async () => {
    const { port, close } = open();
    review();
    expect(within(sheet()).getByText('Reading what these tabs would run…')).toBeTruthy();
    expect(port.manifestSends.map(({ panel }) => panel)).toEqual([0, 1, 2].map(handle));
    expect(button('Approve')!.disabled).toBe(true);
    await settle(() => port.manifestSends.forEach((send, at) => send.resolve(manifestOf(at))));
    expect(heading()).toBe('Approve “Detail”, “Checks” and “Diff” from the github plugin?');
    expect([...sheet().querySelectorAll('dt')].map(({ textContent }) => textContent)).toEqual(['Runs with', 'Uses', 'Runs in']);
    expect(sheet().textContent!.match(/22 commands/g)).toHaveLength(1);
    expect(sheet().textContent!.match(/the selected pull request/g)).toHaveLength(1);
    expect([...sheet().querySelectorAll('.approve-sheet-lines')].map(({ textContent }) => textContent))
      .toEqual([0, 1, 2].map((at) => sheetLines(manifestOf(at))!.join('\n')));
    press('Approve');
    expect(approvals(port)).toEqual([0, 1, 2].map((at) => [handle(at), hashOf(at)]));
    expect(button('Approve')!.disabled).toBe(true);
    await settle(() => port.actions.slice(0, 2).forEach((action) => action.resolve()));
    expect(sheet()).toBeTruthy();
    await settle(() => port.actions[2]!.resolve());
    noSheet();
    expect(close).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Review and approve' }));
  });

  const runsIn = () => [...[...sheet().querySelectorAll('.approve-sheet-row')]
    .find((row) => row.querySelector('dt')!.textContent === 'Runs in')!.querySelectorAll('dd > p')].map(({ textContent }) => textContent);
  const EVERY = 'every space on build-mini, also ones you add later';
  const RULE = 'This approval counts for this popup in every space on build-mini';
  const rules = () => [...sheet().querySelectorAll('.approve-sheet-tab')].map(({ textContent }) => textContent!.includes(RULE));

  it('all for every space: says so once, and names no folder it would be limited to', async () => {
    await ready();
    expect(runsIn()).toEqual([EVERY]);
    expect(rules()).toEqual([true, true, true]);
  });

  it('some for every space and one for its own: says which is which', async () => {
    const { port } = open();
    review();
    await settle(() => port.manifestSends.forEach((send, at) => send.resolve({ ...manifestOf(at), everySpace: at !== 2 })));
    expect(runsIn()).toEqual([`“Detail” and “Checks”: ${EVERY}`, '“Diff”: only app on build-mini']);
    expect(rules()).toEqual([true, true, false]);
  });

  it('none for every space: names the folder, as for a panel', async () => {
    const { port } = open();
    review();
    await settle(() => port.manifestSends.forEach((send, at) => send.resolve(manifestOf(at, { scope: 'project' }))));
    expect(runsIn()).toEqual(['app on build-mini']);
    expect(rules()).toEqual([false, false, false]);
  });

  it('opens the same sheet from any tab', () => {
    const { port } = open();
    fireEvent.click(screen.getByRole('tab', { name: 'Diff' }));
    review();
    expect(port.manifestSends).toHaveLength(3);
  });

  it('some approved: asks for the others only', async () => {
    const { port } = open(['validated', 'untrusted', 'untrusted']);
    fireEvent.click(screen.getByRole('tab', { name: 'Checks' }));
    review();
    expect(port.manifestSends.map(({ panel }) => panel)).toEqual([1, 2].map(handle));
    await settle(() => port.manifestSends.forEach((send, at) => send.resolve(manifestOf(at + 1))));
    expect(heading()).toBe('Approve “Checks” and “Diff” from the github plugin?');
    press('Approve');
    expect(approvals(port)).toEqual([1, 2].map((at) => [handle(at), hashOf(at)]));
  });

  it('one left: has the sheet of a single panel', async () => {
    const { port } = open(['validated', 'validated', 'untrusted']);
    fireEvent.click(screen.getByRole('tab', { name: 'Diff' }));
    review();
    expect(within(sheet()).getByText('Reading what this panel would run…')).toBeTruthy();
    await settle(() => port.manifestSends[0]!.resolve(manifestOf(2)));
    expect(heading()).toBe('Approve “Diff” from the github plugin?');
    expect(runsIn()).toEqual([EVERY]);
    expect(sheet().textContent).toContain(RULE);
  });

  it('all approved: asks nothing', () => {
    open(['validated', 'validated', 'validated']);
    for (const name of NAMES) {
      fireEvent.click(screen.getByRole('tab', { name }));
      expect(screen.queryByRole('button', { name: 'Review and approve' })).toBeNull();
    }
  });

  it('one changed meanwhile: approves the others, says so, and asks again for the new version alone', async () => {
    const { port } = await ready();
    press('Approve');
    await settle(() => {
      port.actions[0]!.resolve();
      port.actions[1]!.reject(new PanelRequestError('manifest_changed', 'changed'));
      port.actions[2]!.resolve();
    });
    expect(alerts()).toEqual(['“Checks” changed while you were reading, so it wasn\'t approved.']);
    expect(within(sheet()).getByText(/are approved\.$/).textContent).toBe('“Detail” and “Diff” are approved.');
    expect(button('Approve')).toBeNull();
    expect(button('Cancel')).toBeNull();
    expect(button('Close')).not.toBeNull();
    press('Show the new version');
    expect(port.manifestSends.slice(3).map(({ panel }) => panel)).toEqual([handle(1)]);
    const next = manifestOf(1, { params: {} }, '9'.repeat(64));
    await settle(() => port.manifestSends[3]!.resolve({ ...next, manifest: next.manifest.replace(/"release":"[^"]+"/, '"release":"99.0.0"') }));
    expect(sheet().textContent).toContain('“Checks”: Changed since the last version you saw: the plugin\'s version.');
    expect(heading()).toBe('Approve “Checks” from the github plugin?');
    press('Approve');
    expect(approvals(port).slice(3)).toEqual([[handle(1), '9'.repeat(64)]]);
    await settle(() => port.actions[3]!.resolve());
    noSheet();
  });

  it('one refused: says which and why, and Approve sends that one again', async () => {
    const { port } = await ready();
    press('Approve');
    await settle(() => {
      port.actions[0]!.resolve();
      port.actions[1]!.resolve();
      port.actions[2]!.reject(new PanelRequestError('internal', "couldn't record the approval"));
    });
    expect(alerts()).toEqual(["Couldn't approve “Diff”: couldn't record the approval"]);
    press('Approve');
    expect(approvals(port).slice(3)).toEqual([[handle(2), hashOf(2)]]);
  });

  it('one changed and another refused: the next reading says of each whether it is what the user last saw', async () => {
    const newer = (at: number, hash: string) => {
      const next = manifestOf(at, {}, hash.repeat(64));
      return { ...next, manifest: next.manifest.replace(/"release":"[^"]+"/, '"release":"99.0.0"') };
    };
    const { port } = await ready();
    const refuse = (from: number) => settle(() => {
      port.actions[from]!.reject(new PanelRequestError('manifest_changed', 'changed'));
      port.actions[from + 1]!.reject(new PanelRequestError('internal', 'the disk is full'));
      port.actions[from + 2]?.resolve();
    });
    const said = () => [...sheet().querySelectorAll('[role="status"]')].map(({ textContent }) => textContent)
      .filter((text) => !text!.includes('approved'));
    press('Approve');
    await refuse(0);
    press('Show the new version');
    // The tab whose write failed moved on too.
    await settle(() => {
      port.manifestSends[3]!.resolve(newer(0, '8'));
      port.manifestSends[4]!.resolve(newer(1, '9'));
    });
    expect(said()).toEqual(['Detail', 'Checks'].map((name) => `“${name}”: Changed since the last version you saw: the plugin's version.`));
    press('Approve');
    expect(approvals(port).slice(3)).toEqual([[handle(0), '8'.repeat(64)], [handle(1), '9'.repeat(64)]]);
    await refuse(3);
    press('Show the new version');
    // One differs in nothing the app compares, the other not at all.
    await settle(() => {
      port.manifestSends[5]!.resolve(newer(0, '7'));
      port.manifestSends[6]!.resolve(newer(1, '9'));
    });
    expect(said()).toEqual(['“Detail”: Changed since the last version you saw: something listed under Details.',
      'No change in “Checks” since you last saw it.']);
  });

  it('a tab that couldn’t be read in between is still compared with what the user last saw', async () => {
    const { port } = await ready();
    press('Approve');
    await settle(() => port.actions.forEach((action, at) => (at === 0 ? action.reject(new PanelRequestError('manifest_changed', 'changed')) : action.resolve())));
    press('Show the new version');
    await settle(() => port.manifestSends[3]!.reject(new PanelRequestError(null, 'gone')));
    press('Try again');
    const next = manifestOf(0, {}, '8'.repeat(64));
    await settle(() => port.manifestSends[4]!.resolve({ ...next, manifest: next.manifest.replace(/"release":"[^"]+"/, '"release":"99.0.0"') }));
    expect(sheet().textContent).toContain('Changed since the last version you saw: the plugin\'s version.');
  });

  it('all refused: stays, and Cancel approved nothing', async () => {
    const { port } = await ready();
    press('Approve');
    await settle(() => port.actions.forEach((action) => action.reject(new PanelRequestError('invalid_request', 'withdrawn'))));
    expect(alerts()).toEqual(NAMES.map((name) => `Couldn't approve “${name}”: withdrawn`));
    press('Cancel');
    noSheet();
  });

  it('one that can\'t be read or shown is left out and named, and the others can be approved', async () => {
    const { port } = open();
    review();
    await settle(() => {
      port.manifestSends[0]!.resolve(manifestOf(0));
      port.manifestSends[1]!.reject(new PanelRequestError('invalid_request', 'still being read'));
      port.manifestSends[2]!.resolve({ ...manifestOf(2), manifest: '{"version":3}' });
    });
    expect(heading()).toBe('Approve “Detail” from the github plugin?');
    expect(alerts()).toEqual([
      "Couldn't read what “Checks” would run, so it isn't included: still being read",
      `This app can't show everything “Diff” would run, so it isn't included. Update Combine to approve it.`,
    ]);
    expect(button('Try again')).not.toBeNull();
    press('Approve');
    expect(approvals(port)).toEqual([[handle(0), hashOf(0)]]);
    await settle(() => port.actions[0]!.resolve());
    expect(within(sheet()).getByText(/is approved\.$/).textContent).toBe('“Detail” is approved.');
    expect(button('Approve')).toBeNull();
    press('Try again');
    expect(port.manifestSends.slice(3).map(({ panel }) => panel)).toEqual([1, 2].map(handle));
  });

  it('the space gone while approving: the sheet goes with the popup’s tabs, and late answers do nothing', async () => {
    const { port, update } = await ready();
    press('Approve');
    update([]);
    noSheet();
    expect(screen.getByText('This detail is no longer available.')).toBeTruthy();
    await settle(() => port.actions.forEach((action, at) => (at === 0 ? action.resolve() : action.reject(new PanelRequestError(null, 'gone')))));
    noSheet();
    expect(document.activeElement).toBe(document.body);
  });

  it('closed while approving: nothing more is sent, and the next popup asks only for what isn\'t approved', async () => {
    const first = await ready();
    press('Approve');
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    noSheet();
    fireEvent.click(screen.getByTestId('detail-close'));
    expect(first.close).toHaveBeenCalledTimes(1);
    first.unmount();
    await settle(() => first.port.actions.forEach((action) => action.resolve()));
    expect(first.port.actions).toHaveLength(3);
    const next = open(['validated', 'untrusted', 'untrusted']);
    fireEvent.click(screen.getByRole('tab', { name: 'Checks' }));
    review();
    expect(next.port.manifestSends.map(({ panel }) => panel)).toEqual([1, 2].map(handle));
  });

  it('tells what the tabs differ in, and a setting nobody approved once', async () => {
    const { port } = open();
    review();
    const add = (manifest: ExecutionManifest, value: string): ExecutionManifest => {
      const held = JSON.parse(manifest.manifest);
      return { ...manifest, unapprovedSettings: ['github.repo'], also: ['prs'],
        params: [{ name: 'repo', value, from: 'setting', setting: 'github.repo' }],
        manifest: JSON.stringify({ ...held, params: { repo: value }, settings: { 'github.repo': value } }) };
    };
    await settle(() => {
      port.manifestSends[0]!.resolve(add(manifestOf(0), 'acme/widgets'));
      port.manifestSends[1]!.resolve(add(manifestOf(1), 'acme/widgets'));
      port.manifestSends[2]!.resolve(manifestOf(2));
    });
    const box = sheet().querySelector('.approve-sheet-attention')!;
    expect(box.querySelector('h3')!.textContent).toBe("Check this value: you haven't approved it yet");
    expect([...box.querySelectorAll('li')].map(({ textContent }) => textContent))
      .toEqual(['Repository: acme/widgets (only “Detail” and “Checks”) · from the space setting github.repo']);
    expect(sheet().textContent).toContain('1 other panel with the same setup: “Pull request”');
  });

  type Held = Record<string, [value: string, from: 'panel' | 'default' | 'setting', setting?: string]>;
  /** What the tab at `at` would run with these parameters and selections. */
  const running = (at: number, params: Held, reads: string[] = [], unapprovedSettings: string[] = []): ExecutionManifest => {
    const manifest = manifestOf(at);
    const held = Object.entries(params);
    return { ...manifest, unapprovedSettings,
      params: held.map(([name, [value, from, setting]]) => ({ name, value, from, ...(setting === undefined ? {} : { setting }) })) as ExecutionManifest['params'],
      manifest: JSON.stringify({ ...JSON.parse(manifest.manifest),
        params: Object.fromEntries(held.map(([name, [value]]) => [name, value])),
        settings: Object.fromEntries(held.flatMap(([, [value, , setting]]) => (setting === undefined ? [] : [[setting, value]]))),
        reads: reads.map((key) => ({ key, kind: null, schema: null, value: null })) }) };
  };
  const answer = (port: MemoryPanelPort, of: (at: number) => ExecutionManifest) =>
    settle(() => port.manifestSends.forEach((send, at) => send.resolve(of(at))));
  const runsWith = () => [...sheet().querySelectorAll('.approve-sheet-row')]
    .find((row) => row.querySelector('dt')!.textContent === 'Runs with')!.querySelector('dd > p')!.textContent;

  it('marks a selection and a settled value only some tabs have, and says where several were set', async () => {
    const { port } = open();
    review();
    await answer(port, (at) => running(at, { lim: ['v5', 'panel'], ...(at === 1 ? { sort: ['new', 'panel'] } : {}) },
      at === 1 ? ['selected_pr', 'branch'] : ['selected_pr']));
    expect(runsWith()).toBe('the selected pull request · the selection branch (only “Checks”) · lim: v5'
      + " · sort: new (only “Checks”) (both set in the tabs' own files)");
  });

  it('says of one value that it was set in the tab’s own file', async () => {
    const { port } = open();
    review();
    await answer(port, (at) => running(at, at === 2 ? { lim: ['v5', 'panel'] } : {}));
    expect(runsWith()).toBe("lim: v5 (set in the tab's own file) (only “Diff”)");
  });

  it('counts a default the tabs share once, and one that differs once for each value', async () => {
    const { port } = open();
    review();
    await answer(port, (at) => running(at, { host: ['x', 'default'], lim: [`v${at}`, 'default'] }));
    expect(runsWith()).toBe("4 values at the plugin's defaults");
  });

  it.each([true, false])('says which tab a setting is for what in, when they differ (unapproved: %s)', async (unapproved) => {
    const { port } = open();
    review();
    await answer(port, (at) => running(at, { [at === 2 ? 'base_repo' : 'repo']: ['acme/widgets', 'setting', 'github.repo'] }, [],
      unapproved ? ['github.repo'] : []));
    const says = 'Repository (only “Detail” and “Checks”) and base_repo (only “Diff”): acme/widgets';
    if (unapproved) {
      expect([...sheet().querySelectorAll('.approve-sheet-attention li')].map(({ textContent }) => textContent))
        .toEqual([`${says} · from the space setting github.repo`]);
    } else expect(runsWith()).toBe(says);
  });

  it('names a repository only some of the row’s tabs use as one', async () => {
    const { port } = open();
    review();
    await answer(port, (at) => running(at, { repo: ['acme/widgets', 'setting', 'github.repo'], ...(at === 0 ? { base: ['acme/widgets', 'setting', 'github.repo'] } : {}) }));
    expect(runsWith()).toBe('base (only “Detail”) and Repository: acme/widgets');
  });

  it('names the repository when other tabs read its setting for nothing it can name', async () => {
    const { port } = open();
    review();
    await answer(port, (at) => {
      const held = running(at, at === 0 ? { repo: ['acme/widgets', 'setting', 'github.repo'] } : {});
      return { ...held, manifest: JSON.stringify({ ...JSON.parse(held.manifest), settings: { 'github.repo': 'acme/widgets' } }) };
    });
    expect(runsWith()).toBe('Repository (only “Detail”): acme/widgets');
  });

  it.each([
    ['one title', ['Notes', 'Notes', 'Log'], 'Approve “Notes (tab 1)”, “Notes (tab 2)” and “Log (tab 3)” from the github plugin?'],
    ['a title that poses as a number', ['Notes', 'Notes', 'Notes (tab 1)'],
      'Approve “Notes (tab 1)”, “Notes (tab 2)” and “Notes (tab 1) (tab 3)” from the github plugin?'],
    ['titles cut alike', [`${'n'.repeat(90)}a`, `${'n'.repeat(90)}b`, 'Log'],
      `Approve “${'n'.repeat(60)}… (tab 1)”, “${'n'.repeat(60)}… (tab 2)” and “Log (tab 3)” from the github plugin?`],
  ])('tells tabs with %s apart', async (_case, titles, says) => {
    const { port } = open(undefined, titles.map((title, at) => viewOf(at, 'untrusted', title, 'issue-detail')));
    review();
    await answer(port, manifestOf);
    expect(heading()).toBe(says);
  });

  it('tabs of two installs are told of one by one', async () => {
    const { port } = open();
    review();
    await settle(() => port.manifestSends.forEach((send, at) => send.resolve(manifestOf(at, { scope: at === 2 ? 'project' : 'host' }))));
    expect(heading()).toBe('Approve “Detail”, “Checks” and “Diff”?');
    expect(within(sheet()).getAllByRole('heading', { level: 3 }).slice(0, 3).map(({ textContent }) => textContent))
      .toEqual(NAMES.map((name) => `“${name}” from the github plugin`));
    expect(sheet().textContent!.match(/is installed for this project only/g)).toHaveLength(1);
  });
});
