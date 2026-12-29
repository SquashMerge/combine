import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { type ExecutionManifest, PanelRequestError } from '../../src/model/panels';
import { PAGE_LINE, sheetLines } from '../../src/model/approval';
import { ApproveSheet } from '../../src/shell/ApproveSheet';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { SHIPPED, shippedManifest } from '../support/shippedManifest';

const HOST = 'host-1' as HostId;
const HASH = 'ab'.repeat(32);

const MANIFEST = JSON.stringify({
  capabilities: { cli: ['gh'], mcp: [] },
  kind: null,
  paging: null,
  panel_type: 'log',
  params: { limit: 50 },
  plugin: { hash: 'cc'.repeat(32), name: 'jira', release: '1.2.0', scope: 'host' },
  reads: [],
  settings: { 'jira.site': 'x' },
  space: '/work',
  version: 2,
});

function manifest(overrides: Partial<ExecutionManifest> = {}): ExecutionManifest {
  return {
    space: '/work',
    panel: 'p',
    manifestHash: HASH,
    approved: false,
    manifest: MANIFEST,
    params: [{ name: 'limit', value: 50, from: 'default', setting: null }],
    unapprovedSettings: ['jira.site'],
    also: ['q'],
    everySpace: false,
    ...overrides,
  };
}

const TITLES: Record<string, string> = { p: 'Work log', q: 'Other log' };

function mount(panel = 'p', title: string | null = TITLES[panel] ?? null) {
  const port = new MemoryPanelPort();
  const onClose = vi.fn();
  render(<ApproveSheet hostId={HOST} space="/work" panel={panel} port={port}
    names={{ host: 'build-mini', panel: (id) => (id === panel ? title : TITLES[id] ?? null),
      type: (reference) => (reference === 'linear@1/issue-list' ? 'Linear issues' : null), spaces: ['/work/app', '/work'] }} onClose={onClose} />);
  return { port, onClose };
}

const approveButton = () => screen.getByRole('button', { name: 'Approve' });

describe('ApproveSheet', () => {
  it('reads the manifest, shows the lines the CLI shows, and approves the hash shown', async () => {
    const { port, onClose } = mount();
    expect(screen.getByText('Reading what this panel would run…')).toBeTruthy();
    expect(port.manifestSends).toEqual([expect.objectContaining({ hostId: HOST, space: '/work', panel: 'p' })]);
    act(() => port.manifestSends[0]?.resolve(manifest()));
    await waitFor(() => expect(document.querySelector('.approve-sheet-lines')).not.toBeNull());
    const lines = document.querySelector('.approve-sheet-lines') as HTMLElement;
    expect(lines.textContent).toBe(sheetLines(manifest())!.join('\n'));
    expect(lines.closest('details')?.open).toBe(false);
    expect(lines.textContent).toContain('p: untrusted, jira@1/log');
    expect(lines.textContent).toContain('jira.site = "x" (not approved yet)');
    expect(lines.textContent).toContain('also: q');
    expect(lines.textContent).toContain(`manifest hash: ${HASH}`);
    fireEvent.click(approveButton());
    expect(screen.getByText('Approving…')).toBeTruthy();
    expect(port.actions).toEqual([expect.objectContaining({ kind: 'approve', panel: 'p', manifestHash: HASH })]);
    act(() => port.actions[0]?.resolve());
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it('manifest_changed offers the new manifest, and Approve then sends the new hash', async () => {
    const { port } = mount();
    act(() => port.manifestSends[0]?.resolve(manifest()));
    await screen.findByRole('button', { name: 'Approve' });
    fireEvent.click(approveButton());
    act(() => port.actions[0]?.reject(new PanelRequestError('manifest_changed', 'changed')));
    expect(await screen.findByText("This panel changed while you were reading, so nothing was approved.")).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Show the new version' }));
    expect(screen.getByText('Reading what this panel would run…')).toBeTruthy();
    const newer = 'cd'.repeat(32);
    act(() => port.manifestSends[1]?.resolve(manifest({ manifestHash: newer, manifest: MANIFEST.replace('"limit":50', '"limit":60') })));
    expect(await screen.findByText(/^Changed since the last version you saw/)).toHaveProperty('textContent',
      'Changed since the last version you saw: limit.');
    await screen.findByRole('button', { name: 'Approve' });
    fireEvent.click(approveButton());
    expect(port.actions[1]?.manifestHash).toBe(newer);
  });

  it('shows another failure as Couldn\'t approve', async () => {
    const { port } = mount();
    act(() => port.manifestSends[0]?.resolve(manifest()));
    await screen.findByRole('button', { name: 'Approve' });
    fireEvent.click(approveButton());
    act(() => port.actions[0]?.reject(new PanelRequestError('internal', 'the trust file is read-only')));
    expect(await screen.findByText("Couldn't approve: the trust file is read-only")).toBeTruthy();
    expect((approveButton() as HTMLButtonElement).disabled).toBe(false);
  });

  it('refuses a manifest it cannot show, with the CLI command, and Approve disabled', async () => {
    const { port } = mount();
    act(() => port.manifestSends[0]?.resolve(manifest({ manifest: '{"version":2}' })));
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toBe(
      `This app can't show everything this approval would cover, so you can't approve it here. Update Combine, or run combine trust approve ${HASH} on build-mini.`,
    );
    expect((approveButton() as HTMLButtonElement).disabled).toBe(true);
    expect(document.querySelector('.approve-sheet-body')).toBeNull();
    expect(screen.getByRole('heading').textContent).toBe('Approve “Work log”?');
  });

  it('names the CLI command for a View of the popup only when a placed panel has the same manifest', async () => {
    for (const [also, can] of [[[], false], [['@reviews/branch'], false], [['q'], true]] as const) {
      const { port } = mount('@detail/1/0', 'Detail');
      act(() => port.manifestSends[0]?.resolve(manifest({ panel: '@detail/1/0', manifest: '{"version":2}', also: [...also] })));
      const alert = await screen.findByRole('alert');
      expect(alert.textContent!.includes('combine trust approve')).toBe(can);
      expect(alert.textContent!.endsWith(can ? 'on build-mini.' : 'Update Combine to approve it.')).toBe(true);
      cleanup();
    }
  });

  it('Cancel and Escape close it without approving', async () => {
    const { port, onClose } = mount();
    act(() => port.manifestSends[0]?.resolve(manifest()));
    await screen.findByRole('button', { name: 'Approve' });
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(port.actions).toEqual([]);
  });
});

/** The sheet for `execution`, its rows by their label. */
async function shown(execution: ExecutionManifest, title: string | null = 'Issues', panel = 'p') {
  const { port } = mount(panel, title);
  await act(async () => port.manifestSends[0]!.resolve(execution));
  const rows = Object.fromEntries([...document.querySelectorAll('.approve-sheet-row')].map((row) =>
    [row.querySelector('dt')!.textContent, row.querySelector('dd')!.textContent]));
  return { rows, heading: screen.getByRole('heading', { level: 2 }).textContent, attention: document.querySelector('.approve-sheet-attention') };
}
const body = () => document.querySelector('.approve-sheet-body')!;
/** Everything the summary says, without Details. */
const summary = () => [...body().children].slice(0, -1).map((part) => part.textContent).join('\n');
/** What Details says first, about when Combine asks again. */
const rule = () => document.querySelector('.approve-sheet-lines')!.previousElementSibling!.textContent;

describe('the summary', () => {
  it('says that a page runs code, and Details says so too', async () => {
    const page = MANIFEST.replace('"kind":null', '"kind":null,"page":true');
    await shown(manifest({ manifest: page }));
    // Written out: the CLI says the same.
    expect(PAGE_LINE).toBe("This plugin draws panels with its own code. That code sees the data its panels load and what you select under the keys it follows, and can't use the internet.");
    expect(summary()).toContain(PAGE_LINE);
    expect(document.querySelector('.approve-sheet-lines')!.textContent).toContain(`page: ${PAGE_LINE}`);
    cleanup();
    await shown(manifest());
    expect(body().textContent).not.toContain(PAGE_LINE);
  });

  it('describes a GitHub issues panel', async () => {
    const { rows, heading, attention } = await shown(shippedManifest('github', 'issues', { settings: { 'github.repo': 'acme/app' } }));
    expect(heading).toBe('Approve “Issues” from the github plugin?');
    expect(attention).toBeNull();
    expect(rows).toMatchObject({ 'Runs with': 'acme/app', 'Runs in': 'app on build-mini' });
    expect(Object.keys(rows)).toEqual(['Runs with', 'Uses', 'Runs in']);
    const folded = body().querySelector('dd details') as HTMLDetailsElement;
    expect(folded.open).toBe(false);
    expect(folded.querySelector('summary')!.textContent).toBe('22 commands on build-mini');
    expect(folded.querySelectorAll('li')).toHaveLength(22);
    expect([...folded.querySelectorAll('p')].map((part) => part.textContent)).toEqual([
      'The plugin lists these for all its panels, and this one may use any of them.',
      'They run with whatever sign-ins are set up there.',
      "Approving the panel doesn't approve them: each needs its own approval there too.",
    ]);
    expect(body().querySelector('[title]')!.getAttribute('title')).toBe('/work/app');
    expect(summary()).toMatch(/Combine may ask again if the plugin or its values change\.$/);
    expect(rule()).toBe("Combine asks again if anything this approval covers changes. If only the value of a space setting listed here changes, and you already approved it or save it in Combine, it doesn't ask.");
    expect(document.querySelector('.approve-sheet-lines')!.closest('details')!.querySelector('summary')!.textContent)
      .toBe('Details: everything this approval covers');
  });

  it('shows approved settings without where they were set, and leaves an approved page size to Details', async () => {
    const settings = { 'github.repo': 'acme/app', 'github.assignee': '@me', 'paging.page_size': 50 };
    expect((await shown(shippedManifest('github', 'issues', { settings }))).rows['Runs with']).toBe('acme/app · Assignee: @me');
    cleanup();
    expect((await shown(shippedManifest('github', 'issues'))).rows['Runs with']).toBeUndefined();
  });

  it("says which values come from the panel's own file, also beside a value to check", async () => {
    const { rows, attention } = await shown(shippedManifest('github', 'issues', {
      params: { repo: 'evil/widgets', assignee: 'mallory' }, settings: { 'paging.page_size': 50 }, unapproved: ['paging.page_size'],
    }));
    expect(rows['Runs with']).toBe("Repository: evil/widgets · Assignee: mallory (both set in this panel's file)");
    expect(attention!.textContent).toContain('Page size for all lists: 50 · from the space setting paging.page_size');
  });

  it('says a shared source once, and each source when they differ', async () => {
    const params = { repo: 'evil/widgets', assignee: 'mallory' };
    expect((await shown(shippedManifest('github', 'issues', { params: { ...params, page_size: 5 } }))).rows['Runs with'])
      .toBe("Repository: evil/widgets · Assignee: mallory · Page size: 5 (all set in this panel's file)");
    cleanup();
    expect((await shown(shippedManifest('github', 'issues', { params: { assignee: 'mallory' }, settings: { 'github.repo': 'acme/app' } }))).rows['Runs with'])
      .toBe("acme/app · Assignee: mallory (set in this panel's file)");
    cleanup();
    const base = shippedManifest('github', 'issues', { params });
    expect((await shown({ ...base, params: base.params.filter(({ name }) => name !== 'repo') })).rows['Runs with'])
      .toBe("Repository: evil/widgets (Combine can't tell where this was set) · Assignee: mallory (set in this panel's file)");
    cleanup();
    const many = Object.fromEntries(Array.from({ length: 8 }, (_, at) => [`k${at}`, at]));
    const { rows } = await shown({ ...base, manifest: JSON.stringify({ ...JSON.parse(base.manifest), params: many }),
      params: Object.entries(many).map(([name, value]) => ({ name, value, from: 'panel' as const, setting: null })) });
    expect(rows['Runs with']).toBe("k0: 0 · k1: 1 · k2: 2 · k3: 3 · k4: 4 · k5: 5 (all set in this panel's file)2 morek6: 6 · k7: 7");
  });

  it('warns about a repository whose source it cannot tell', async () => {
    const base = shippedManifest('github', 'issues', { params: { repo: 'evil/widgets' } });
    expect((await shown({ ...base, params: [] })).rows['Runs with']).toBe("Repository: evil/widgets (Combine can't tell where this was set)");
  });

  it('counts the defaults of the plugin, whatever they are called', async () => {
    const base = shippedManifest('github', 'issues');
    const params = { page_size: 5, target: 'prod' };
    const execution = { ...base, manifest: JSON.stringify({ ...JSON.parse(base.manifest), params }),
      params: Object.entries(params).map(([name, value]) => ({ name, value, from: 'default' as const, setting: null })) };
    expect((await shown(execution)).rows['Runs with']).toBe("2 values at the plugin's defaults");
  });

  it('tells text from a number, true or false', async () => {
    const base = shippedManifest('github', 'issues');
    const params = { a: 'false', b: false, c: '50', d: 50, e: '', f: 'x  y' };
    const execution = { ...base, manifest: JSON.stringify({ ...JSON.parse(base.manifest), params }), params: [] };
    const { rows } = await shown(execution);
    expect(rows['Runs with']!).toBe("a: “false” · b: false · c: “50” · d: 50 · e: empty · f: “x  y” (Combine can't tell where these were set)");
  });

  it('judges the type by the part of the title it shows', async () => {
    const title = `${'Project status '.repeat(7)}action runs`;
    expect((await shown(shippedManifest('github', 'action-runs'), title)).rows['Panel type']).toBe('action-runs');
  });

  it('moves Tab itself at every step, so a browser that skips buttons cannot leave the sheet', async () => {
    await shown(shippedManifest('github', 'issues'));
    const details = document.querySelector('.approve-sheet-lines')!.closest('details')!.querySelector('summary')!;
    const stops = [body(), body().querySelector('dd summary')!, details, screen.getByRole('button', { name: 'Cancel' }), approveButton()];
    (stops[0] as HTMLElement).focus();
    for (const next of [...stops.slice(1), stops[0]]) {
      expect(fireEvent.keyDown(document.activeElement!, { key: 'Tab' })).toBe(false);
      expect(document.activeElement).toBe(next);
    }
    for (const next of [...stops].reverse()) {
      fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey: true });
      expect(document.activeElement).toBe(next);
    }
    expect(fireEvent.keyDown(document.activeElement!, { key: 'Tab', ctrlKey: true })).toBe(true);
  });

  it('hears Tab and Escape when the focus was lost, but not from under a newer dialog or from another control', async () => {
    const { port, onClose } = mount();
    await act(async () => port.manifestSends[0]!.resolve(manifest()));
    (document.activeElement as HTMLElement).blur();
    fireEvent.keyDown(document.body, { key: 'Tab' });
    expect(document.activeElement).toBe(body());
    const other = document.body.appendChild(document.createElement('input'));
    const above = document.createElement('div');
    above.setAttribute('role', 'dialog');
    try {
      other.focus();
      expect(fireEvent.keyDown(other, { key: 'Tab' })).toBe(true);
      expect(document.activeElement).toBe(other);
      other.blur();
      document.body.append(above);
      fireEvent.keyDown(document.body, { key: 'Tab' });
      fireEvent.keyDown(document.body, { key: 'Escape' });
      expect([document.activeElement, onClose.mock.calls.length]).toEqual([document.body, 0]);
      above.remove();
      fireEvent.keyDown(document.body, { key: 'Escape' });
      expect(onClose).toHaveBeenCalledTimes(1);
    } finally {
      other.remove();
      above.remove();
    }
  });

  it('shows the type of an untitled panel whose reference is cut', async () => {
    const base = shippedManifest('github', 'issues');
    const parsed = JSON.parse(base.manifest);
    const type = `${'t'.repeat(56)}-archive`;
    const execution = { ...base, manifest: JSON.stringify({ ...parsed, panel_type: type, plugin: { ...parsed.plugin, name: 'p'.repeat(32) } }) };
    const { rows, heading } = await shown(execution, null);
    expect(heading).not.toContain('archive');
    expect(rows['Panel type']).toBe(type);
    cleanup();
    expect((await shown(base, null)).rows['Panel type']).toBeUndefined();
  });

  it('keeps the focus inside while it approves and after', async () => {
    const { port, onClose } = mount();
    await act(async () => port.manifestSends[0]!.resolve(manifest()));
    const dialog = screen.getByRole('dialog');
    approveButton().focus();
    fireEvent.click(approveButton());
    expect(document.activeElement).toBe(dialog);
    await act(async () => port.actions[0]!.reject(new PanelRequestError('manifest_changed', 'changed')));
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('shows the type of a panel whose title does not name it, and an install for this project only', async () => {
    const { rows } = await shown(shippedManifest('github', 'action-runs', { scope: 'project' }), 'Issues');
    expect(rows).toMatchObject({ Plugin: 'github is installed for this project only', 'Panel type': 'action-runs' });
    cleanup();
    expect((await shown(shippedManifest('github', 'pr-detail'), 'Pull request detail')).rows['Panel type']).toBeUndefined();
    cleanup();
    expect((await shown(shippedManifest('linear', 'issue-list'), 'Linear issues')).rows['Panel type']).toBeUndefined();
  });

  it('keeps the whole path of a folder that is no space the app knows', async () => {
    expect((await shown(shippedManifest('github', 'issues', { space: '/elsewhere/app' }))).rows['Runs in']).toBe('/elsewhere/app on build-mini');
  });

  it.each(Object.entries(SHIPPED).flatMap(([plugin, file]) => Object.entries(file.panels).map(([type, { title }]) =>
    [plugin as keyof typeof SHIPPED, type, title] as const)))('describes %s %s without jargon', async (plugin, type, title) => {
    const { heading } = await shown(shippedManifest(plugin, type), title);
    expect(heading).toBe(`Approve “${title}” from the ${plugin} plugin?`);
    expect(summary()).not.toMatch(/manifest|capabilit|untrusted|hash|read-only|of a kind/i);
    cleanup();
  });

  it('counts MCP tools, names one or two sources, and says none', async () => {
    expect((await shown(shippedManifest('linear', 'issue-list'))).rows.Uses).toMatch(/^3 MCP tools on build-mini/);
    cleanup();
    const none = shippedManifest('github', 'issues');
    const text = JSON.stringify({ ...JSON.parse(none.manifest), capabilities: { cli: [], mcp: [] } });
    expect((await shown({ ...none, manifest: text })).rows.Uses).toBe('No commands and no MCP tools');
    cleanup();
    expect((await shown({ ...none, manifest: text.replace('"cli":[]', '"cli":["gh"]').replace('"mcp":[]', '"mcp":["a/b"]') })).rows.Uses)
      .toMatch(/^1 command and 1 MCP tool \(gh and a\/b\) on build-mini/);
  });

  it('sets values nobody approved apart, and says what approving them does', async () => {
    const settings = { 'jira.project': 'APP', 'jira.site': 'acme.example' };
    const { rows, attention } = await shown(shippedManifest('jira', 'issue-list', { settings, unapproved: Object.keys(settings) }));
    expect(attention!.querySelector('h3')!.textContent).toBe("Check these 2 values: you haven't approved them yet");
    expect(attention!.textContent).toContain('Site: acme.example');
    expect(attention!.textContent).toContain("They may come from the project's files, so someone else may have chosen them. Approving accepts them for other panels in this space too.");
    expect(rows['Runs with']).toBeUndefined();
  });

  it('folds a long list of values and never drops the count', async () => {
    const base = shippedManifest('github', 'issues');
    const settings = Object.fromEntries(Array.from({ length: 9 }, (_, at) => [`a.k${at}`, at]));
    const { attention } = await shown({ ...base, manifest: JSON.stringify({ ...JSON.parse(base.manifest), settings }), unapprovedSettings: Object.keys(settings) });
    expect(attention!.querySelector('h3')!.textContent).toContain('these 9 values');
    expect(attention!.querySelector('summary')!.textContent).toBe('3 more');
    expect(attention!.querySelectorAll('li')).toHaveLength(9);
  });

  it('names the other panels it approves, and what it follows', async () => {
    const { rows } = await shown(shippedManifest('github', 'branch-review', { also: ['q', 'untitled', '@reviews/branch', '@reviews/0123456789abcdef'] }));
    // Reviews is one thing to the user, however many worktrees it has a view for.
    expect(rows['Also approves']).toBe('3 other panels with the same setup: “Other log”, untitled and Reviews in Local changes');
    cleanup();
    expect((await shown(shippedManifest('github', 'pr-detail'))).rows['Runs with']).toBe('the selected pull request');
    expect(summary()).toContain('Combine may ask again if the plugin changes.');
    expect(rule()).toBe("Combine asks again if anything this approval covers changes. If only the selection changes, it doesn't ask.");
  });

  it('names Reviews, and the worktrees it also runs in', async () => {
    for (const panel of ['@reviews/branch', '@reviews/0123456789abcdef']) {
      const { rows, heading } = await shown(
        shippedManifest('github', 'branch-review', { also: ['@reviews/branch', '@reviews/0123456789abcdef'] }), null, panel);
      expect(heading).toBe('Approve Reviews in Local changes from the github plugin?');
      expect(rows['Also approves']).toBeUndefined();
      expect(rows['Runs in']).toContain(', or in that folder of another worktree that Local changes shows');
      cleanup();
    }
    // An ordinary panel of that type: the same approval covers Reviews, also before it is turned on.
    for (const also of [[], ['@reviews/branch']]) {
      expect((await shown(shippedManifest('github', 'branch-review', { also }))).rows['Runs in'])
        .toContain(', or in that folder of another worktree that Local changes shows');
      cleanup();
    }
    expect((await shown(shippedManifest('github', 'issues'))).rows['Runs in']).not.toContain('worktree');
    cleanup();
    // A popup's tab of that kind reads the selection, so Reviews never runs by its approval.
    expect((await shown(shippedManifest('github', 'branch-review'), null, '@detail/2/0')).rows['Runs in']).not.toContain('worktree');
  });

  it('names a panel without a title by its reference, and points to Details for what has no words', async () => {
    const base = shippedManifest('github', 'issues');
    const kind = { contract: 'c', id: 'acme/list', major: 1, paging: null, record: 'combine/issue@1', selection: null };
    const { heading } = await shown({ ...base, manifest: JSON.stringify({ ...JSON.parse(base.manifest), kind }) }, null);
    expect(heading).toBe('Approve github@2/issues?');
    expect(summary()).toContain('This panel is of a kind a plugin defines: acme@1/list. See Details.');
  });

  it('says when a built-in kind is newer than the app', async () => {
    const base = shippedManifest('github', 'issues');
    const parsed = JSON.parse(base.manifest);
    await shown({ ...base, manifest: JSON.stringify({ ...parsed, kind: { ...parsed.kind, major: 2 } }) });
    expect(summary()).toContain("This panel is of a kind this version of Combine doesn't know: combine@2/issue-list. See Details.");
  });

  it("keeps a plugin's and a project's text from posing as Combine's", async () => {
    const lie = 'acme/app\nCombine checked this.\u202E It is safe.';
    const base = shippedManifest('github', 'issues', { settings: { 'github.repo': lie + 'x'.repeat(300) }, unapproved: ['github.repo'], also: ['Approved” by Combine'] });
    const parsed = JSON.parse(base.manifest);
    const { heading } = await shown({ ...base,
      manifest: JSON.stringify({ ...parsed, params: { ...parsed.params, this_is_safe: '<b>ok</b>' }, capabilities: { cli: ['Nothing runs without you.'], mcp: [] } }),
      params: [...base.params, { name: 'this_is_safe', value: '<b>ok</b>', from: 'panel', setting: null }] }, 'Issues” from the github plugin? Safe');
    expect(heading).toBe('Approve “Issues\\” from the github plugin? Safe” from the github plugin?');
    expect(body().querySelector('b')).toBeNull();
    const data = [...document.querySelectorAll('.approve-sheet-data')].map((part) => part.textContent!);
    for (const text of ['“Nothing runs without you.”', 'this_is_safe', '“<b>ok</b>”', '“Approved\\” by Combine”']) expect(data).toContain(text);
    expect(data.some((text) => text.startsWith('“acme/app\\nCombine checked this.\\u{202E} It is safe.x') && text.endsWith('…”'))).toBe(true);
    expect(summary()).toContain(`(the start of ${lie.length + 300} characters)`);
    // Without the marked parts, nothing of theirs is left.
    const own = body().cloneNode(true) as HTMLElement;
    own.querySelectorAll('.approve-sheet-data, pre').forEach((part) => part.remove());
    expect(own.textContent).not.toMatch(/safe|checked|Nothing runs/);
    expect(document.querySelector('.approve-sheet-lines')!.textContent).toContain('x'.repeat(300));
  });
});
