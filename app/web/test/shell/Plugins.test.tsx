import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostsSnapshot, HostView } from '../../src/model/hosts';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type {
  InstalledPlugin, PluginOutcome, PluginReview, PluginTarget, SourceReview, UpdatedPanels,
} from '../../src/model/pluginManagement';
import { PAGE_LINE } from '../../src/model/approval';
import { ManagementFailure } from '../../src/model/spaceManagement';
import { LATE_CLICK_MS, Plugins, type PluginsOpening } from '../../src/shell/Plugins';
import { MemoryPluginManagementPort } from '../support/memoryPluginManagementPort';
import { HOST_A, HOST_B, host, snapshot } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const mini = host('mini', HOST_A, connected, [], { id: 'herdr-core', instance: 'core-a' });
const other = host('other', HOST_B, connected, [], { id: 'herdr-core', instance: 'core-b' });
const away: HostView = { ...mini, connection: { kind: 'connecting' }, spacesLive: false };
const OFFER = '18446744073709551615' as DecimalU64;

const hostTarget = (name: string): PluginTarget => ({ name, scope: { type: 'host' } });
const projectTarget = (name: string): PluginTarget => ({ name, scope: { type: 'project', path: '/path/to/project' } });

const plugin = (name: string, change: Partial<InstalledPlugin> = {}): InstalledPlugin => ({
  target: hostTarget(name), release: '2.2.1', plugin_hash: 'cc'.repeat(32), project: 'not_project', copy: { type: 'good' }, update: null,
  needs_approval: [], needs_approval_count: 0, not_set_up: 0, missing_programs: [],
  updated_panels: null, ...change,
});

const listed = (change: Partial<Extract<PluginOutcome, { type: 'listed' }>> = {}): PluginOutcome => ({
  type: 'listed', installed: [plugin('github', { update: '2.3.0' })], starters: [{ name: 'jira', release: '2.1.1' }],
  starters_missing: false, settings_unusable: false, ...change,
});

const source = (change: Partial<SourceReview> = {}): SourceReview => ({
  kind: 'cli', label: 'gh', state: 'approve', command: '/usr/bin/gh pr list --repo {repo: string matching "a b"}',
  url: null, cwd: null, details: ['output: json; timeout: 8000 ms (default); ttl: 10000 ms (default)'],
  env_names: [], bearer_env: null, tools: [], dropped_tools: [], used_by: [], added: false,
  ...change,
});

const tool = (name: string, approved = false, added = false) => ({ name, approved, added });

const server = (change: Partial<SourceReview> = {}): SourceReview => source({
  kind: 'mcp', label: 'linear', command: null, url: 'https://mcp.linear.app/mcp', details: ['timeout_ms: 1'],
  bearer_env: 'LINEAR_API_KEY', tools: [tool('list_issues'), tool('get_issue')],
  ...change,
});

type Install = Extract<PluginReview, { type: 'install' }>;

const install = (change: Partial<Install> = {}): Install => ({
  type: 'install', target: hostTarget('jira'), release: '2.1.1', action: { type: 'install' }, old_copy_unusable: false,
  panels: [{ title: 'Issues', added: true }], removed_panels: [], removed_sources: [], sources: [source()], unchecked: [],
  files: [{ path: 'plugin.json', hash: 'abc', change: 'added' }], skipped: ['.git'], plugin_hash: 'f00d', notes: [],
  ...change,
});

const review = (
  body: PluginReview, offer: DecimalU64 | null = OFFER, updated_panels: UpdatedPanels | null = null,
): PluginOutcome => ({ type: 'review', offer, review: body, updated_panels });

function mount(options: {
  hosts?: HostView[]; initialHost?: HostId | null; initialReview?: PluginsOpening | null;
} = {}) {
  const port = new MemoryPluginManagementPort();
  let current: HostsSnapshot = snapshot(options.hosts ?? [mini, other]);
  let held = false;
  let dismissed = 0;
  const element = () => (
    <Plugins
      initialHost={options.initialHost === undefined ? HOST_A : options.initialHost}
      initialReview={options.initialReview ?? null}
      snapshot={current}
      currentHosts={() => current}
      isOpen={() => true}
      enterHeld={() => held}
      port={port}
      onDismiss={() => { dismissed++; }}
    />
  );
  const view = render(element());
  return {
    port,
    push(hosts: HostView[]) {
      current = snapshot(hosts, '2');
      view.rerender(element());
    },
    /** A newer snapshot the screen has not rendered yet. */
    advance(hosts: HostView[]) { current = snapshot(hosts, '2'); },
    hold(value: boolean) { held = value; },
    dismissed: () => dismissed,
    request: (at = port.requests.length - 1) => port.requests[at]!,
    async answer(outcome: PluginOutcome, at = port.requests.length - 1) {
      await act(async () => port.requests[at]!.resolve(outcome));
    },
    async fail(error: unknown, at = port.requests.length - 1) {
      await act(async () => port.requests[at]!.reject(error));
    },
  };
}

type Mounted = ReturnType<typeof mount>;

const button = (name: string) => screen.getByRole('button', { name });
const click = (name: string) => fireEvent.click(button(name), { detail: 1 });
/** The starter row's Review; the folder field has one too. */
const reviewStarter = () =>
  fireEvent.click(within(screen.getByRole('list', { name: 'Available' })).getByRole('button', { name: 'Review' }), { detail: 1 });
const dialogText = () => document.querySelector('.plugins')!.textContent ?? '';
const confirmButton = () => screen.queryByTestId('plugins-confirm');
const press = (key: string, more: object = {}) =>
  fireEvent.keyDown(document.activeElement ?? document.body, { key, ...more });

/** The list, then the review a click on `name` asks for, answered with `body`. */
async function open(screenUnder: Mounted, name: string, body: PluginReview, offer: DecimalU64 | null = OFFER,
  list: PluginOutcome = listed()) {
  await screenUnder.answer(list);
  if (name === 'Review') reviewStarter();
  else click(name);
  await screenUnder.answer(review(body, offer));
}

const uninstall: PluginReview = {
  type: 'uninstall', target: hostTarget('github'), release: '2.2.1',
  kept_sources: { type: 'known', labels: ['cli gh', 'mcp linear'] }, falls_back: null, dependents: ['acme'],
  refreshes: [], unchecked: ['broken'],
};

describe('the list', () => {
  it('reads the chosen host and lists what is installed and available', async () => {
    const screenUnder = mount();
    expect(screen.getByRole('status').textContent).toBe('Reading plugins on mini…');
    expect(screenUnder.request().op).toEqual({ type: 'list' });
    expect(screenUnder.request().target).toEqual({ hostId: HOST_A, expected: { connectionNumber: '1', instance: 'core-a' } });
    await screenUnder.answer(listed({
      installed: [
        plugin('github', { update: '2.3.0', needs_approval: ['gh', 'linear'], needs_approval_count: 3 }),
        plugin('linear', { target: projectTarget('linear'), project: 'unknown', copy: { type: 'differs' } }),
      ],
      starters_missing: true,
      settings_unusable: true,
    }));
    const rows = [...document.querySelectorAll('[data-plugin]')].map((row) => row.textContent);
    expect(rows[0]).toContain('github 2.2.1 · Whole host');
    expect(rows[0]).toContain('Version 2.3.0 is available.');
    expect(rows[0]).toContain('3 sources wait for your approval: gh, linear and 1 more.');
    expect(rows[1]).toContain('linear 2.2.1 · Only /path/to/project');
    expect(rows[1]).toContain("Combine can't check the project folder.");
    expect(rows[1]).toContain('This copy differs from the one that ships with Combine.');
    expect(dialogText()).toContain("The plugins that ship with Combine aren't on mini.");
    expect(dialogText()).toContain("Combine can't use settings.json on mini");
    expect(document.querySelector('[data-starter="jira"]')!.textContent).toContain('jira 2.1.1');
  });

  it('offers only Uninstall for an orphaned project install', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed({
      installed: [plugin('github', {
        target: projectTarget('github'), project: 'missing', update: '2.3.0', needs_approval: ['gh'],
        needs_approval_count: 1,
      })],
    }));
    const row = document.querySelector('[data-plugin="github"]') as HTMLElement;
    expect(row.textContent).toContain("The project folder wasn't found.");
    expect(within(row).getAllByRole('button').map((entry) => entry.textContent)).toEqual(['Uninstall']);
  });

  it('says which program is missing, and names only the sources that wait for an approval', async () => {
    const screenUnder = mount();
    const project = { target: projectTarget('gone'), project: 'missing' } as const;
    const acli = { name: 'acli', sign_in: 'acli jira auth login', found: null };
    const moved = { name: '/old/acli', sign_in: null, found: '/new/acli' };
    await screenUnder.answer(listed({
      installed: [
        plugin('jira', { missing_programs: [acli] }),
        plugin('acme', {
          missing_programs: [{ name: '/opt/a\u202Eb', sign_in: null, found: null }], needs_approval: ['prs'], needs_approval_count: 1,
        }),
        plugin('notes', { not_set_up: 1 }),
        plugin('older', { not_set_up: 2, update: '3.0.0' }),
        plugin('moved', { missing_programs: [moved] }),
        plugin('both', { missing_programs: [moved], update: '3.0.0' }),
        plugin('gone', { ...project, missing_programs: [acli], not_set_up: 1 }),
      ],
    }));
    const row = (name: string) => document.querySelector(`[data-plugin="${name}"]`) as HTMLElement;
    const lines = (name: string) => [...row(name).querySelectorAll('p')].map((line) => line.textContent);
    const buttons = (name: string) => within(row(name)).getAllByRole('button').map((entry) => entry.textContent);
    expect(lines('jira')).toEqual([
      "Needs acli, which isn't installed on this host. Install it there, sign in with acli jira auth login, then reload the list.",
    ]);
    expect(buttons('jira')).toEqual(['Uninstall']);
    expect(lines('acme')).toEqual([
      "Needs /opt/a\\u{202E}b, which isn't installed on this host. Install it there, then reload the list.",
      '1 source waits for your approval: prs.',
    ]);
    expect(buttons('acme')).toEqual(['Review sources', 'Uninstall']);
    expect(lines('notes')).toEqual(["1 source isn't set up on this host. Review sources says how to add it."]);
    expect(buttons('notes')).toEqual(['Review sources', 'Uninstall']);
    expect(lines('older')).toEqual([
      'Version 3.0.0 is available.', "2 sources aren't set up on this host. Try Review update first.",
    ]);
    expect(buttons('older')).toEqual(['Review update', 'Review sources', 'Uninstall']);
    expect(lines('moved')).toEqual([
      "/old/acli isn't there any more, but Combine found /new/acli. Use Review setup to run that one.",
    ]);
    expect(buttons('moved')).toEqual(['Review setup', 'Uninstall']);
    expect(lines('both')[1]).toContain('Use Review update to run that one.');
    expect(buttons('both')).toEqual(['Review update', 'Uninstall']);
    expect(buttons('gone')).toEqual(['Uninstall']);
    expect(lines('gone')).toHaveLength(1);
    fireEvent.click(within(row('moved')).getByRole('button', { name: 'Review setup' }), { detail: 1 });
    expect(screenUnder.request().op).toEqual({ type: 'preview', of: { type: 'starter', target: hostTarget('moved') } });
  });

  it('unusable copies', async () => {
    const screenUnder = mount();
    const broken = (name: string, fix: 'repair' | 'update' | 'reinstall', project: boolean) => plugin(name, {
      copy: { type: 'unusable', fix }, update: fix === 'update' ? '2.3.0' : null,
      ...(project ? { target: projectTarget(name), project: 'present' } : {}),
    });
    await screenUnder.answer(listed({
      starters: [],
      installed: [false, true].flatMap((project) => (['repair', 'update', 'reinstall'] as const)
        .map((fix) => broken(`${fix}-${project}`, fix, project))),
    }));
    for (const project of [false, true]) {
      const row = (fix: string) => document.querySelector(`[data-plugin="${fix}-${project}"]`) as HTMLElement;
      const buttons = (fix: string) => within(row(fix)).getAllByRole('button').map((entry) => entry.textContent);
      expect(row('repair').querySelector('.plugins__problem')!.textContent).toBe("The installed copy can't be used.");
      expect(buttons('repair')).toEqual(['Repair', 'Uninstall']);
      expect(row('update').textContent).toContain("The installed copy can't be used.Version 2.3.0 is available.");
      expect(buttons('update')).toEqual(['Review update', 'Uninstall']);
      expect(row('reinstall').querySelector('.plugins__problem')!.textContent)
        .toBe("The installed copy can't be used. Uninstall it, then install it again.");
      expect(buttons('reinstall')).toEqual(['Uninstall']);
    }
  });

  it.each([
    ['refused', 'why it failed', ["Can't read plugins on mini.", 'why it failed']],
    ['update_combine', null, ["Combine's command line on mini is missing or out of date."]],
    ['unavailable', null, ["Combine couldn't read plugins on mini. Nothing was changed. Try again."]],
    ['busy', null, ['Another plugin change is in progress on mini.']],
    ['too_large', null, ['This is too large to show here.']],
  ] as const)('says why the list was refused: %s', async (code, message, texts) => {
    const screenUnder = mount();
    await screenUnder.answer({ type: 'refused', code, message });
    for (const text of texts) expect(screen.getByRole('alert').textContent).toContain(text);
    click('Reload list');
    expect(screenUnder.port.ops()).toEqual(['list', 'list']);
  });

  it('keeps the newer list when an earlier read answers late', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    click('Reload list');
    click('Reload list');
    await screenUnder.answer(listed({ starters: [{ name: 'latest', release: '1.0.0' }] }), 2);
    await screenUnder.answer(listed({ starters: [{ name: 'early', release: '1.0.0' }] }), 1);
    expect(dialogText()).toContain('latest 1.0.0');
    expect(dialogText()).not.toContain('early 1.0.0');
  });

  it('says an empty host has nothing, and a host away is not connected', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed({ installed: [], starters: [] }));
    expect(screen.getByText('No plugins installed.')).toBeTruthy();
    screenUnder.push([away, other]);
    expect(screen.getByRole('status').textContent).toBe('mini is not connected.');
    expect(document.activeElement).toBe(screen.getByTestId('plugins-host'));
    expect(screenUnder.port.requests).toHaveLength(1);
  });

  it('shows every string from the host with its hidden characters written out', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed({
      installed: [plugin('a\u202Eb', {
        release: '1\u00070', target: { name: 'a\u202Eb', scope: { type: 'project', path: '/x\ny\u2066' } },
        project: 'present', needs_approval: ['g\u200Bh'], needs_approval_count: 1,
      })],
      starters: [],
    }));
    const text = document.querySelector('[data-plugin]')!.textContent!;
    expect(text).toContain('a\\u{202E}b 1\\u{0007}0 · Only /x\\ny\\u{2066}');
    expect(text).toContain('g\\u{200B}h');
    expect(dialogText()).not.toMatch(/[\u202E\u2066\u200B\u0007]/u);
    click('Uninstall');
    await screenUnder.answer(review({
      ...uninstall, target: screenUnder.request().op.type === 'preview'
        ? { name: 'a\u202Eb', scope: { type: 'project', path: '/x\ny\u2066' } } : hostTarget('x'),
      kept_sources: { type: 'known', labels: ['cli\u202E gh'] }, dependents: ['d\u202Ee'],
    }));
    expect(dialogText()).not.toMatch(/[\u202E\u2066\u200B\u0007]/u);
    expect(dialogText()).toContain('d\\u{202E}e');
  });

  it('writes out hidden characters in a host name in the picker', () => {
    mount({ hosts: [{ ...mini, name: 'mi\u202Eni' }, other] });
    expect(screen.getByRole('option', { name: 'mi\\u{202E}ni' })).toBeTruthy();
  });

  it('escapes what an install review shows, files and skipped files included', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review', install({
      panels: [{ title: 'Is\u202Esues', added: false }], removed_panels: ['O\u200Fld'],
      sources: [source({ label: 'g\u202Eh', env_names: ['A\u001BB'], used_by: ['u\u2028v'] })],
      files: [{ path: 'a\rb', hash: 'h\u202E', change: 'same' }], skipped: ['s\tk\u00A0p'], plugin_hash: 'p\u0000q',
    }));
    click('Show files (1)');
    expect(dialogText()).not.toMatch(/[\u202E\u200F\u001B\u2028\r\t\u00A0\u0000]/u);
    for (const shown of ['Is\\u{202E}sues', 'O\\u{200F}ld', 'A\\u{001B}B', 'u\\u{2028}v', 'a\\rb', 's\\tk\\u{00A0}p',
      'p\\u{0000}q']) {
      expect(dialogText()).toContain(shown);
    }
  });
});

describe('the install review', () => {
  it('shows the summary first, the files only on request, and installs on one click', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    reviewStarter();
    expect(screenUnder.request().op).toEqual({ type: 'preview', of: { type: 'starter', target: hostTarget('jira') } });
    expect(screen.getByRole('alertdialog', { name: 'Review jira' })).toBeTruthy();
    expect(document.activeElement).toBe(button('Cancel'));
    expect(confirmButton()).toBeNull();
    await screenUnder.answer(review(install()));
    expect(screen.getByRole('alertdialog', { name: 'Install jira 2.1.1?' })).toBeTruthy();
    expect(document.activeElement).toBe(button('Cancel'));
    const text = dialogText();
    for (const shown of ['For the whole host mini.', 'Panels:Issues', 'What it runs on mini (1 source):', 'gh · CLI source',
      '/usr/bin/gh pr list --repo {repo: string matching "a b"}', 'output: json; timeout: 8000 ms (default)',
      "Runs in the space's folder.", "You're approving this."]) {
      expect(text).toContain(shown);
    }
    expect(text).not.toContain('plugin.json');
    expect(screenUnder.port.ops()).toEqual(['list', 'preview']);

    click('Show files (1)');
    expect(button('Hide files').getAttribute('aria-expanded')).toBe('true');
    expect(screen.getByRole('list', { name: 'Files' }).textContent).toBe('Added · plugin.json · abc');
    expect(screen.getByRole('list', { name: 'Skipped files' }).textContent).toBe('.git');
    expect(dialogText()).toContain('Plugin hash: f00d');
    click('Hide files');
    expect(screen.queryByRole('list', { name: 'Files' })).toBeNull();

    const confirm = button('Install and approve 1 source');
    fireEvent.click(confirm, { detail: 1 });
    fireEvent.click(confirm, { detail: 1 });
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm']);
    expect(screenUnder.request().op).toEqual({ type: 'confirm', offer: OFFER });
    expect(confirm.textContent).toBe('Installing…');
    // Nothing closes the review while the host works.
    press('Escape');
    click('Cancel');
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    expect(screenUnder.dismissed()).toBe(0);

    await screenUnder.answer({ type: 'done', release: '2.1.1', guidance: 'Sign in with acli.', needs_approval: false });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(dialogText()).toContain('Installed jira 2.1.1.Sign in with acli.');
    expect(document.activeElement).toBe(button('Done'));
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list']);
  });

  it('builds the confirm target at the click', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review', install());
    screenUnder.push([{ ...mini, backend: { id: 'herdr-core', instance: 'core-new' } }, other]);
    click('Install and approve 1 source');
    expect(screenUnder.request().target.expected.instance).toBe('core-new');
  });

  it('keeps what it showed while the host list is redrawn', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    click('Reload list');
    const stale = screenUnder.request();
    reviewStarter();
    expect(stale.signal!.aborted).toBe(true);
    await screenUnder.answer(review(install()));
    const confirm = button('Install and approve 1 source');
    const body = screen.getByRole('region', { name: 'Review details' });
    const before = body.innerHTML;
    button('Cancel').focus();
    await act(async () => stale.resolve(listed({ starters: [] })));
    screenUnder.push([{ ...mini, name: 'mini' }, other]);
    expect(body.innerHTML).toBe(before);
    expect(confirmButton()).toBe(confirm);
    expect(confirm.parentElement!.lastElementChild).toBe(confirm);
    expect(document.activeElement).toBe(button('Cancel'));
    expect(screenUnder.port.ops()).toEqual(['list', 'list', 'preview']);
    // The list it interrupted is read once the review is gone.
    click('Cancel');
    expect(screenUnder.port.ops()).toEqual(['list', 'list', 'preview', 'list']);
  });

  it('names what an update adds, removes and drops', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), release: '3.0.0', action: { type: 'update', from: '2.2.1' },
      panels: [{ title: 'Pulls', added: false }, { title: 'Checks', added: true }], removed_panels: ['Old'],
      sources: [server({ state: 'approve_changed', dropped_tools: ['save_issue'] })], unchecked: ['broken'],
      notes: [{ type: 'new_major', from: 2, to: 3 }, { type: 'pins_may_break', from: '2.2.1' },
        { type: 'kinds_changed', kinds: ['github/pr'] }],
    }));
    expect(screen.getByRole('alertdialog', { name: 'Update github from 2.2.1 to 3.0.0?' })).toBeTruthy();
    for (const shown of ['Checks · New', 'Removed: Old', 'https://mcp.linear.app/mcp', 'Uses the key in LINEAR_API_KEY.',
      'It changed since it was approved.', "You're approving these tools: list_issues, get_issue.",
      'This drops the approval of these tools: save_issue.',
      "Combine couldn't check broken, because its installed copy can't be read.",
      'This is a new major version. Panels made with github@2 will show "Plugin missing"',
      'Projects that pin github 2.2.1 in .workspace/plugins.lock.json', 'Panels already placed may ask for your approval again.']) {
      expect(dialogText()).toContain(shown);
    }
    click('Show files (1)');
    expect(dialogText()).toContain('Changed kinds: github/pr');
    expect(button('Update and approve 1 source')).toBeTruthy();
  });

  it('says first that a plugin draws panels with its own code', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), action: { type: 'update', from: '2.2.1' },
      notes: [{ type: 'draws_panels' }, { type: 'pins_may_break', from: '2.2.1' }],
    }));
    const line = screen.getByText(PAGE_LINE);
    expect(line.compareDocumentPosition(screen.getByText(/^Projects that pin/)) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('marks what an update newly uses and says what it stops using', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), release: '2.3.0', action: { type: 'update', from: '2.2.1' },
      sources: [
        source({ label: 'fresh', added: true }),
        source({ label: 'same', state: 'approved' }),
        server({ label: 'linear', state: 'add_tools',
          tools: [tool('list_issues', true), tool('get_issue', false, true), tool('get_team', false, true)] }),
        server({ label: 'new-server', added: true, tools: [tool('search', false, true)] }),
        source({ label: 'both', state: 'approved' }),
      ],
      removed_sources: [
        { kind: 'cli', label: 'old-cli', tools: [] },
        { kind: 'mcp', label: 'sentry', tools: ['list_errors', 'get_error'] },
        { kind: 'mcp', label: 'linear', tools: ['save_issue'] },
        // The CLI source of this label stays: the MCP server is gone.
        { kind: 'mcp', label: 'both', tools: ['run'] },
      ],
    }));
    const block = (label: string) => document.querySelector(`[data-source="${label}"]`) as HTMLElement;
    const heading = (label: string) => within(block(label)).getByRole('heading').textContent;
    expect(heading('fresh')).toBe('fresh · CLI source · New');
    expect(heading('new-server')).toBe('new-server · MCP server · New');
    expect(heading('same')).toBe('same · CLI source');
    expect(heading('linear')).toBe('linear · MCP server');
    expect(block('linear').textContent).toContain('New tools: get_issue, get_team.');
    for (const label of ['fresh', 'same', 'new-server']) expect(block(label).textContent).not.toContain('New tools');
    const lines = [...screen.getByRole('region', { name: 'Review details' }).querySelectorAll('p')]
      .map((line) => line.textContent).filter((line) => line.startsWith('No longer uses'));
    expect(lines).toEqual([
      'No longer uses the CLI source old-cli. Its approval, if it has one, stays.',
      'No longer uses the MCP server sentry (tools: list_errors, get_error). Its approval, if it has one, stays.',
      'No longer uses these linear tools: save_issue.',
      'No longer uses the MCP server both (tools: run). Its approval, if it has one, stays.',
    ]);
    // None of it waits for Show files.
    expect(button('Show files (1)').getAttribute('aria-expanded')).toBe('false');
  });

  it('says what a removed source was even when the new copy uses none', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), action: { type: 'update', from: '2.2.0' }, sources: [],
      removed_sources: [{ kind: 'cli', label: 'g\u202Eh', tools: [] }],
    }));
    expect(dialogText()).toContain('No longer uses the CLI source g\\u{202E}h.');
    expect(dialogText()).not.toContain('\u202E');
  });

  it('does not call a move to an older major new', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), action: { type: 'replace', from: '3.0.0' }, notes: [{ type: 'new_major', from: 3, to: 2 }],
    }));
    expect(dialogText()).toContain('This is an older major version. Panels made with github@3 will show "Plugin missing"');
  });

  it('source blocks', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), release: '2.3.0', action: { type: 'update', from: '2.2.1' },
      sources: [
        source({ label: 'replaced', state: 'replace', used_by: ['acme 1.2.0'], command: '"a b" a b "\\u{0007}"',
          env_names: ['GH_HOST', 'GH_TOKEN'] }),
        source({ label: 'kept', state: 'approved', env_names: ['ONE'] }),
        source({ label: 'added', state: 'add', env_names: ['NEW'] }),
        source({ label: 'fresh', env_names: ['OLD'] }),
        server({ label: 'tools', state: 'add_tools', url: null, bearer_env: null, command: 'npx linear', cwd: '/srv',
          env_names: ['KEY'], tools: [tool('list_issues', true), tool('get_issue')] }),
        source({ label: 'jira-search', state: 'missing', command: null, details: [] }),
        server({ label: 'gone', state: 'missing', url: null, bearer_env: null, details: [] }),
      ],
    }));
    const block = (label: string) => document.querySelector(`[data-source="${label}"]`)!.textContent!;
    expect([...document.querySelectorAll('[data-source="replaced"] .plugins__command')].map((line) => line.textContent))
      .toEqual(['"a b" a b "\\u{0007}"', 'output: json; timeout: 8000 ms (default); ttl: 10000 ms (default)']);
    // The saved values are not what gets approved when the definition is added or replaced.
    expect(block('replaced')).toContain('Also sets GH_HOST and GH_TOKEN. Combine doesn\'t show their values here.This');
    expect(block('added')).toContain('Also sets NEW. Combine doesn\'t show its value here.This');
    expect(block('fresh')).toContain('Also sets OLD. Combine doesn\'t show its value here. '
      + 'To see it, run combine approvals list on mini. Approving covers the values saved there now.');
    expect(dialogText()).toContain('What it runs on mini (7 sources):');
    expect(block('replaced')).toContain('This replaces the version saved on mini, including any changes made to it');
    expect(block('replaced')).toContain('Also used by acme 1.2.0, which will run the new version too.');
    expect(block('kept')).toContain('Already approved.');
    expect(block('kept')).not.toContain('Approving covers');
    expect(block('added')).toContain('This adds it to mini and approves it.');
    expect(block('tools')).toContain("The server is already approved.You're approving these tools: get_issue."
      + 'Already approved tools: list_issues.');
    expect(block('tools')).toContain('Runs in /srv.');
    expect(block('tools')).toContain('To see it, open settings.json on mini.');
    expect(block('jira-search')).toContain("jira-search isn't set up on mini. Add it to settings.json there");
    expect(block('gone')).toContain("gone isn't set up on mini. Run combine approvals mcp approve <name> --proposal there");
    expect(block('gone')).toContain('Its tools: list_issues, get_issue.');
    expect(block('gone')).not.toContain('approving');
    expect(button('Update and approve 3 sources and 1 tool')).toBeTruthy();
  });

  it('points at something that shows the saved values in each state', async () => {
    const screenUnder = mount();
    const stdio = (label: string, state: SourceReview['state']) => server({
      label, state, url: null, bearer_env: null, command: 'npx server', cwd: '/srv', env_names: ['KEY'],
    });
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), action: { type: 'update', from: '2.2.0' },
      sources: [
        stdio('pending', 'approve'), stdio('changed', 'approve_changed'), stdio('approved', 'approved'),
        stdio('more', 'add_tools'),
        source({ label: 'cli-pending', env_names: ['A'] }), source({ label: 'cli-approved', state: 'approved', env_names: ['A'] }),
      ],
    }));
    const hint = (label: string) =>
      /To see it, (.*? on mini)\./.exec(document.querySelector(`[data-source="${label}"]`)!.textContent!)?.[1];
    // `mcp approve` prints a definition only while it has one to approve.
    expect(hint('pending')).toBe('run combine approvals mcp approve pending on mini');
    expect(hint('changed')).toBe('run combine approvals mcp approve changed on mini');
    expect(hint('approved')).toBe('open settings.json on mini');
    expect(hint('more')).toBe('open settings.json on mini');
    expect(hint('cli-pending')).toBe('run combine approvals list on mini');
    expect(hint('cli-approved')).toBe('run combine approvals list on mini');
  });

  it.each([
    ['/path/to/my-project', '/path/to/my-project'],
    ['/path/to/my project', "'/path/to/my project'"],
    ['/path/R&D; $HOME (1)', "'/path/R&D; $HOME (1)'"],
    ["/path/it's", "'/path/it'\\''s'"],
  ])('names the project %s for a shell in the command for a missing server', async (path, word) => {
    const screenUnder = mount();
    const target: PluginTarget = { name: 'github', scope: { type: 'project', path } };
    await open(screenUnder, 'Uninstall', { ...uninstall }, OFFER,
      listed({ installed: [plugin('github', { target, needs_approval: ['gone'], needs_approval_count: 1 })] }));
    click('Cancel');
    click('Review sources');
    await screenUnder.answer(review({
      type: 'sources', target, release: '2.2.1',
      sources: [server({ label: 'gone', state: 'missing', url: null, bearer_env: null, details: [] })],
    }, null));
    expect(dialogText()).toContain(
      `Run combine approvals mcp approve <name> --proposal --project ${word} there, then review again.`);
  });

  it('counts a tool added to an approved server on its own', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), action: { type: 'update', from: '2.2.0' },
      sources: [server({ state: 'add_tools', tools: [tool('get_issue')] })],
    }));
    expect(button('Update and approve 1 tool')).toBeTruthy();
  });

  it('claims no approval or dropped grant for a folder install, then offers the source review', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    fireEvent.change(screen.getByTestId('plugins-folder'), { target: { value: 'relative' } });
    fireEvent.click(screen.getByTestId('plugins-folder-review'), { detail: 1 });
    expect(screen.getByRole('alert').textContent).toBe('Enter the full path of a folder on mini, starting with /.');
    fireEvent.change(screen.getByTestId('plugins-folder'), { target: { value: '/path/to/plugin' } });
    fireEvent.click(screen.getByTestId('plugins-folder-review'), { detail: 1 });
    expect(screenUnder.request().op).toEqual({ type: 'preview', of: { type: 'folder', folder: '/path/to/plugin' } });
    await screenUnder.answer(review(install({
      target: hostTarget('acme'), release: '1.0.0',
      sources: [
        source({ env_names: ['A'] }), server({ state: 'approve_changed', dropped_tools: ['save_issue'] }),
        server({ label: 'more', state: 'add_tools', tools: [tool('get_issue')] }),
      ],
    })));
    expect(dialogText()).toContain("Sources aren't approved here. You can review them after installing.");
    expect(dialogText()).toContain('Not approved.');
    expect(dialogText()).toContain('It changed since it was approved, so it needs your approval again.');
    expect(dialogText()).toContain('Tools not approved yet: get_issue.');
    expect(dialogText()).not.toMatch(/You're approving|approves it|drops the approval|Approving covers/);
    click('Install');
    await screenUnder.answer({ type: 'done', release: '1.0.0', guidance: null, needs_approval: true });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list']);
    expect(dialogText()).toContain('Installed acme 1.0.0. Its sources need your attention.');
    const offer = screen.getByTestId('plugins-notice-review');
    expect(document.activeElement).toBe(offer);
    await screenUnder.answer(listed());
    expect(document.activeElement).toBe(offer);
    fireEvent.click(offer, { detail: 1 });
    expect(screenUnder.request().op).toEqual({ type: 'preview', of: { type: 'sources', target: hostTarget('acme') } });
    expect(document.activeElement).toBe(button('Cancel'));
    // The install's notice doesn't follow into the review it offered.
    expect(dialogText()).not.toContain('Installed acme 1.0.0.');
    await screenUnder.answer(review({ type: 'sources', target: hostTarget('acme'), release: '1.0.0', sources: [source()] }));
    expect(screen.getByRole('alertdialog', { name: 'Approve sources for acme?' })).toBeTruthy();
    expect(dialogText()).toContain('Its panels need these on mini:');
    click('Approve 1 source');
    await screenUnder.answer({ type: 'done', release: '1.0.0', guidance: null, needs_approval: false });
    expect(dialogText()).toContain('Approved. Retry the panel if it still shows an error.');
    expect(screen.queryByTestId('plugins-notice-review')).toBeNull();
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list', 'preview', 'confirm', 'list']);
  });

  it('opens and confirms nothing from a click or Enter carried over from a folder install', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    const field = screen.getByTestId('plugins-folder');
    fireEvent.change(field, { target: { value: '/path/to/plugin' } });
    fireEvent.click(screen.getByTestId('plugins-folder-review'), { detail: 1 });
    await screenUnder.answer(review(install({ target: projectTarget('acme'), release: '1.0.0' })));
    screenUnder.hold(true);
    fireEvent.click(button('Install'), { detail: 0 });
    await screenUnder.answer({ type: 'done', release: '1.0.0', guidance: null, needs_approval: true });
    const sent = ['list', 'preview', 'confirm', 'list'];
    expect(screenUnder.port.ops()).toEqual(sent);
    const offer = screen.getByTestId('plugins-notice-review');
    // The second click of a double click, the held Enter's repeat, and the activation it would make.
    fireEvent.click(offer, { detail: 2 });
    expect(fireEvent.keyDown(offer, { key: 'Enter', repeat: true })).toBe(false);
    fireEvent.click(offer, { detail: 0 });
    expect(screenUnder.port.ops()).toEqual(sent);
    expect(screen.queryByRole('alertdialog')).toBeNull();

    fireEvent.keyUp(offer, { key: 'Enter' });
    screenUnder.hold(false);
    fireEvent.click(offer, { detail: 0 });
    expect(screenUnder.request().op).toEqual({ type: 'preview', of: { type: 'sources', target: projectTarget('acme') } });
  });

  it('sends the user to the list for an installed folder whose sources are unapproved', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    fireEvent.change(screen.getByTestId('plugins-folder'), { target: { value: '/path/to/plugin' } });
    fireEvent.click(screen.getByTestId('plugins-folder-review'), { detail: 1 });
    await screenUnder.answer(review(install({ action: { type: 'up_to_date' } }), null));
    expect(dialogText()).toContain("Its sources aren't approved yet. Use Review sources in the list.");
    expect(dialogText()).not.toContain('You can review them after installing.');
    expect(confirmButton()).toBeNull();
  });

  it.each([
    [{ type: 'replace', from: '2.3.0' }, 'Replace github 2.3.0 with 2.2.1?', 'Replace and approve 1 source', 'Installing…'],
    [{ type: 'repair' }, 'Repair github 2.2.1?', 'Repair', 'Repairing…'],
  ] as const)('titles a %o review', async (action, title, label, waiting) => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), release: '2.2.1', action, sources: action.type === 'repair' ? [] : [source()],
      old_copy_unusable: true,
    }));
    expect(screen.getByRole('alertdialog', { name: title })).toBeTruthy();
    expect(dialogText()).toContain("The installed copy can't be read, so Combine can't say what this changes.");
    click(label);
    expect(confirmButton()!.textContent).toBe(waiting);
  });

  it('has nothing to confirm for an installed release', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review update', install({
      target: hostTarget('github'), release: '2.2.1', action: { type: 'up_to_date' }, sources: [],
    }), null);
    expect(dialogText()).toContain('github 2.2.1 is already installed.');
    expect(confirmButton()).toBeNull();
    click('Close');
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });
});

describe('source and uninstall reviews', () => {
  it('nothing left to approve', async () => {
    const screenUnder = mount({ initialReview: { preview: { type: 'sources', target: hostTarget('github') }, keyHeld: false } });
    expect(screenUnder.port.ops()).toEqual(['preview']);
    await screenUnder.answer(review({
      type: 'sources', target: hostTarget('github'), release: '2.2.1', sources: [source({ state: 'approved' })],
    }, null));
    expect(dialogText()).toContain('Nothing here needs your approval. Retry the panel if it still shows an error.');
    expect(confirmButton()).toBeNull();
    click('Close');
    expect(screenUnder.port.ops()).toEqual(['preview', 'list']);
    expect(document.activeElement).toBe(button('Done'));
  });

  it('only closes when every source left is missing', async () => {
    const screenUnder = mount({ initialReview: { preview: { type: 'sources', target: hostTarget('github') }, keyHeld: false } });
    await screenUnder.answer(review({
      type: 'sources', target: hostTarget('github'), release: '2.2.1',
      sources: [source({ state: 'missing', command: null, details: [] })],
    }, null));
    expect(dialogText()).not.toContain('Nothing here needs your approval');
    expect(button('Close')).toBeTruthy();
    expect(confirmButton()).toBeNull();
  });

  it('says what an uninstall removes and keeps', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    expect(screen.getByRole('alertdialog', { name: 'Uninstall github 2.2.1?' })).toBeTruthy();
    for (const shown of ['This removes it from the whole host mini and deletes the installed copy, unless another install uses it.',
      'Panels already placed stay where they are and show "Plugin missing".',
      'These plugins use it and may stop working: acme.', 'Still set up and approved on mini: cli gh, mcp linear.',
      "Combine couldn't check broken, because its installed copy can't be read.",
      'If you install the same files again, panels you approved before run without asking.']) {
      expect(dialogText()).toContain(shown);
    }
    click('Uninstall');
    expect(confirmButton()!.textContent).toBe('Uninstalling…');
    await screenUnder.answer({ type: 'done', release: '2.2.1', guidance: null, needs_approval: false });
    expect(dialogText()).toContain('Uninstalled github 2.2.1.');
  });

  it('names the plugins that refresh on its events apart from those that need it', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', { ...uninstall, refreshes: ['digest', 'b\u202Eoard'] });
    const lines = [...screen.getByRole('alertdialog').querySelectorAll('p')].map((line) => line.textContent);
    expect(lines).toContain('These plugins use it and may stop working: acme.');
    expect(lines).toContain('These plugins have a panel that refreshes on its events: digest, b\\u{202E}oard.');
    cleanup();
    const none = mount();
    await open(none, 'Uninstall', uninstall);
    expect(dialogText()).not.toContain('refreshes on its events');
  });

  it.each([
    ['copy_unusable', "so it can't list the sources it used. They stay as they are."],
    ['settings_unusable', "so it can't say which sources stay approved. Uninstalling doesn't change that file."],
  ] as const)('says why kept sources are unknown: %s', async (type, text) => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', { ...uninstall, kept_sources: { type }, falls_back: '2.2.0' });
    expect(dialogText()).toContain(text);
    expect(dialogText()).toContain('This project will use github 2.2.0 from the whole host instead.');
    expect(dialogText()).not.toContain('Panels already placed stay');
  });
});

describe('outcomes', () => {
  async function confirming() {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    return screenUnder;
  }

  it('refused review', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    reviewStarter();
    const sentence = "gh isn't installed where Combine looks for it (/usr/bin). Install it, then review again.";
    await screenUnder.answer({ type: 'refused', code: 'refused', message: sentence });
    expect([...screen.getByRole('alert').querySelectorAll('p')].map((line) => line.textContent))
      .toEqual(["Can't review jira on mini.", sentence]);
    expect(confirmButton()).toBeNull();
    click('Close');
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'list']);
  });

  it('not sent', async () => {
    const screenUnder = await confirming();
    await screenUnder.fail(new ManagementFailure('invoke_failed', 'not_sent', 'The desktop refused it.'));
    expect(screen.getByRole('alert').textContent).toBe('Nothing was sent. The desktop refused it.');

    cleanup();
    const gone = mount();
    await open(gone, 'Uninstall', uninstall);
    gone.advance([away, other]);
    fireEvent.click(screen.getByTestId('plugins-confirm'), { detail: 1 });
    expect(gone.port.ops()).not.toContain('confirm');
    expect(document.body.textContent).toContain("mini's connection changed. Nothing was sent. Review it again.");

    cleanup();
    const port = await confirming();
    await port.fail(new ManagementFailure('host_changed', 'not_sent', 'This request is no longer current.'));
    expect(screen.getByRole('alert').textContent).toBe("mini's connection changed. Nothing was sent. Review it again.");
  });

  it('sends nothing for a newer connection the screen has not drawn yet', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    screenUnder.advance([{ ...mini, connectionNumber: '2' as DecimalU64 }, other]);
    fireEvent.click(screen.getByTestId('plugins-confirm'), { detail: 1 });
    expect(screenUnder.port.ops()).not.toContain('confirm');
    expect(screen.getByRole('alert').textContent).toBe("mini's connection changed. Nothing was sent. Review it again.");
  });

  it('calls an unreadable reply unclear while the host is still connected', async () => {
    const screenUnder = await confirming();
    await screenUnder.fail(new ManagementFailure('invalid_response', 'unknown', 'bad'));
    expect(screen.getByRole('alert').textContent)
      .toBe("Combine didn't get a clear answer from mini. The change may or may not have been made. Check the list.");
  });

  it('says a too large install changed nothing and names the commands', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Review', install());
    click('Install and approve 1 source');
    await screenUnder.answer({ type: 'refused', code: 'too_large', message: null });
    expect(screen.getByRole('alert').textContent).toBe(
      'This is too large to show here. Nothing was done. On mini, use combine plugin install or combine approvals instead.');
  });

  it('names combine plugin uninstall for an uninstall too large to review', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    click('Uninstall');
    await screenUnder.answer({ type: 'refused', code: 'too_large', message: null });
    expect(screen.getByRole('alert').textContent)
      .toBe('This is too large to show here. On mini, use combine plugin uninstall instead.');
  });

  it('outcome unknown', async () => {
    const screenUnder = await confirming();
    screenUnder.push([away, other]);
    await screenUnder.fail(new ManagementFailure('disconnected', 'unknown', 'changed'), 2);
    expect(screen.getByRole('alert').textContent)
      .toBe('Combine lost contact before mini answered. The change may or may not have been made. Check the list.');
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm']);
    screenUnder.push([{ ...mini, connectionNumber: '2' as DecimalU64 }, other]);
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list']);
    expect(screen.getByRole('alert').textContent).toContain('may or may not have been made');
    expect(button('Reload list')).toBeTruthy();
  });

  it.each([
    [{ type: 'unknown' },
      ["Combine didn't get a clear answer from mini. The change may or may not have been made. Check the list."]],
    [{ type: 'partial', message: 'github 2.2.1 was installed, but its sources weren\'t approved.', plugin_changed: true,
      sources_changed: false }, ["but its sources weren't approved.", 'Check the list below.']],
    [{ type: 'refused', code: 'changed', message: null }, ['Something changed on mini since you opened this. Nothing was done.']],
    [{ type: 'refused', code: 'expired', message: null }, ['This review is out of date. Nothing was done.']],
    [{ type: 'refused', code: 'unavailable', message: null }, ["Can't do that on mini.", 'Nothing was done. Try again.']],
    [{ type: 'refused', code: 'update_combine', message: null }, ["Can't do that on mini.", 'Nothing was done.', 'out of date']],
    [{ type: 'refused', code: 'refused', message: 'why' }, ["Can't do that on mini.", 'why']],
    [{ type: 'refused', code: 'too_large', message: null },
      ['This is too large to show here. Nothing was done. On mini, use combine plugin uninstall instead.']],
  ] as const)('ends the review and reads the list after %o', async (outcome, texts) => {
    const screenUnder = await confirming();
    await screenUnder.answer(outcome);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    for (const text of texts) expect(screen.getByRole('alert').textContent).toContain(text);
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list']);
  });

  it('busy keeps the review', async () => {
    const screenUnder = await confirming();
    await screenUnder.answer({ type: 'refused', code: 'busy', message: null });
    expect(screen.getByRole('alertdialog', { name: 'Uninstall github 2.2.1?' })).toBeTruthy();
    expect(screen.getByRole('alert').textContent).toBe('Another plugin change is in progress on mini. Try again in a moment.');
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm']);
    click('Uninstall');
    expect(screenUnder.request().op).toEqual({ type: 'confirm', offer: OFFER });
    expect(screen.queryByRole('alert')).toBeNull();
    await screenUnder.fail(new ManagementFailure('busy', 'not_sent', 'A plugin change is already in progress.'));
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    expect(confirmButton()!.textContent).toBe('Uninstall');
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'confirm']);
  });

  it('session changed', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    click('Uninstall');
    const late = screenUnder.request();
    screenUnder.push([{ ...mini, connectionNumber: '2' as DecimalU64 }, other]);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(late.signal!.aborted).toBe(true);
    await act(async () => late.resolve(review(uninstall)));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'list']);

    fireEvent.change(screen.getByTestId('plugins-host'), { target: { value: HOST_B } });
    expect(screenUnder.request().target.hostId).toBe(HOST_B);
  });

  it('never opens a review by itself once its host has gone', () => {
    const screenUnder = mount({
      hosts: [away, other], initialReview: { preview: { type: 'sources', target: hostTarget('github') }, keyHeld: false },
    });
    screenUnder.push([mini, other]);
    expect(screenUnder.port.ops()).toEqual(['list']);
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });
});

describe('a review that changes under the pointer or the keys', () => {
  const footer = () => [...confirmButton()?.parentElement?.children ?? button('Cancel').parentElement!.children]
    .map((entry) => entry.textContent);

  it('keeps Cancel first and confirm last from loading to busy', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    reviewStarter();
    expect(footer()).toEqual(['Cancel']);
    expect(button('Cancel').parentElement!.classList.contains('plugins__review-actions')).toBe(true);
    await screenUnder.answer(review(install()));
    expect(footer()).toEqual(['Cancel', 'Install and approve 1 source']);
    click('Install and approve 1 source');
    expect(footer()).toEqual(['Cancel', 'Installing…']);
    await screenUnder.answer({ type: 'refused', code: 'busy', message: null });
    expect(footer()).toEqual(['Cancel', 'Install and approve 1 source']);
  });

  it('keeps the newer review when an earlier preview answers late', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    reviewStarter();
    click('Cancel');
    click('Uninstall');
    await screenUnder.answer(review(uninstall, '2' as DecimalU64), 2);
    const confirm = screen.getByTestId('plugins-confirm');
    const shown = dialogText();
    await screenUnder.answer(review(install()), 1);
    expect(dialogText()).toBe(shown);
    expect(confirmButton()).toBe(confirm);
    expect(confirm.textContent).toBe('Uninstall');
    fireEvent.click(confirm, { detail: 1 });
    expect(screenUnder.request().op).toEqual({ type: 'confirm', offer: '2' });
  });

  it('leaves the focus where it is when the review arrives', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    reviewStarter();
    const details = screen.getByRole('region', { name: 'Review details' });
    details.focus();
    await screenUnder.answer(review(install()));
    expect(document.activeElement).toBe(details);
  });

  it('sends nothing for the second click of a double click', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    fireEvent.click(screen.getByTestId('plugins-confirm'), { detail: 2 });
    expect(screenUnder.port.ops()).toEqual(['list', 'preview']);
  });
});

describe('results and progress', () => {
  const scrolls = (text: string) => screen.getByText(text).closest('[data-plugins-scroll], .plugins__scroll') !== null;

  it('shows a result outside the scrolling list', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    await screenUnder.answer({ type: 'partial', message: 'Half was done.', plugin_changed: true, sources_changed: false });
    expect(scrolls('Half was done.')).toBe(false);
    expect(screen.getByRole('alert').classList.contains('plugins__notice')).toBe(true);
    screenUnder.push([away, other]);
    expect(scrolls('Half was done.')).toBe(false);
  });

  it('shows the busy line and an install result outside the scrolling review', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    fireEvent.change(screen.getByTestId('plugins-folder'), { target: { value: '/path/to/plugin' } });
    fireEvent.click(screen.getByTestId('plugins-folder-review'), { detail: 1 });
    await screenUnder.answer(review(install({ target: hostTarget('acme'), release: '1.0.0' })));
    click('Install');
    await screenUnder.answer({ type: 'done', release: '1.0.0', guidance: null, needs_approval: true });
    expect(scrolls('Installed acme 1.0.0. Its sources need your attention.')).toBe(false);
    fireEvent.click(screen.getByTestId('plugins-notice-review'), { detail: 1 });
    expect(screen.queryByText('Installed acme 1.0.0. Its sources need your attention.')).toBeNull();
    await screenUnder.answer(review({ type: 'sources', target: hostTarget('acme'), release: '1.0.0', sources: [source()] }));
    click('Approve 1 source');
    await screenUnder.answer({ type: 'refused', code: 'busy', message: null });
    expect(scrolls('Another plugin change is in progress on mini. Try again in a moment.')).toBe(false);
  });
});

describe('a click meant for the button that was there', () => {
  const partial: PluginOutcome = { type: 'partial', message: 'Half was done.', plugin_changed: true, sources_changed: false };
  let now = 0;
  beforeEach(() => {
    now = 50_000;
    vi.spyOn(performance, 'now').mockImplementation(() => now);
  });
  afterEach(() => vi.restoreAllMocks());

  async function ended(outcome: PluginOutcome) {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    await screenUnder.answer(outcome);
    await screenUnder.answer(listed());
    return screenUnder;
  }
  const clickAs = (name: string, detail: number) => fireEvent.click(button(name), { detail });

  it.each<[string, PluginOutcome, string]>([
    ['partial', partial, 'Half was done.'],
    ['unknown', { type: 'unknown' }, 'may or may not have been made'],
  ])('keeps a %s result from a late click on Done or Reload list', async (_type, outcome, text) => {
    const screenUnder = await ended(outcome);
    // The second click of a double click begun on confirm, however late it is reported.
    now = 90_000;
    clickAs('Done', 2);
    clickAs('Reload list', 2);
    for (const at of [0, LATE_CLICK_MS - 1]) {
      now = 50_000 + at;
      clickAs('Done', 1);
      clickAs('Reload list', 1);
    }
    expect(screenUnder.dismissed()).toBe(0);
    expect(screen.getByRole('alert').textContent).toContain(text);
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list']);
    now = 90_000;
    clickAs('Done', 1);
    expect(screenUnder.dismissed()).toBe(1);
  });

  it('closes on steady clicking once the window is over', async () => {
    const screenUnder = await ended(partial);
    // One run of clicks on Done: each is soon enough after the last to count up.
    for (const [at, detail] of [[50, 1], [450, 2], [850, 3]] as const) {
      now = 50_000 + at;
      clickAs('Done', detail);
    }
    expect(screenUnder.dismissed()).toBe(0);
    now = 50_000 + 1250;
    clickAs('Done', 4);
    expect(screenUnder.dismissed()).toBe(1);
  });

  it('keeps a result from a second Enter, and leaves Escape and the focus alone', async () => {
    const screenUnder = await ended(partial);
    expect(document.activeElement).toBe(button('Done'));
    now += 50;
    // A native button's Enter is a click on it with no count.
    clickAs('Done', 0);
    clickAs('Reload list', 0);
    expect(screenUnder.dismissed()).toBe(0);
    expect(screen.getByRole('alert').textContent).toContain('Half was done.');
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list']);
    expect(document.activeElement).toBe(button('Done'));
    press('Escape');
    expect(screenUnder.dismissed()).toBe(1);
    now = 50_000 + LATE_CLICK_MS;
    clickAs('Done', 0);
    expect(screenUnder.dismissed()).toBe(2);
  });

  it('does not count a run begun on Cancel for the list', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    clickAs('Cancel', 1);
    clickAs('Done', 2);
    expect(screenUnder.dismissed()).toBe(0);
  });

  it('closes at once after a result that is no problem, but not on a double click', async () => {
    const screenUnder = await ended({ type: 'done', release: '2.2.1', guidance: null, needs_approval: false });
    clickAs('Done', 2);
    expect(screenUnder.dismissed()).toBe(0);
    clickAs('Done', 1);
    expect(screenUnder.dismissed()).toBe(1);
  });

  it('keeps the lost result on a host that has gone', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    screenUnder.push([away, other]);
    await screenUnder.fail(new ManagementFailure('disconnected', 'unknown', 'changed'), 2);
    clickAs('Done', 1);
    clickAs('Done', 2);
    expect(screenUnder.dismissed()).toBe(0);
    now += LATE_CLICK_MS;
    clickAs('Done', 1);
    expect(screenUnder.dismissed()).toBe(1);
  });
});

describe('a change that ends while another host is viewed', () => {
  const choose = (hostId: HostId) => fireEvent.change(screen.getByTestId('plugins-host'), { target: { value: hostId } });
  const elsewhere = 'A plugin change on mini ended while you viewed another host. Choose mini to see the result.';
  const unknown = "Combine didn't get a clear answer from mini.";
  const installed = 'Uninstalled github 2.2.1.';
  const done: PluginOutcome = { type: 'done', release: '2.2.1', guidance: null, needs_approval: false };

  /** A confirm on mini still on its way, then one on the other host that has ended. */
  async function twoChanges() {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    const at = screenUnder.port.requests.length - 1;
    choose(HOST_B);
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    await screenUnder.answer(done);
    await screenUnder.answer(listed());
    return { screenUnder, at };
  }

  it("keeps this host's result and buttons, and shows the other's when it is chosen", async () => {
    const { screenUnder, at } = await twoChanges();
    expect(dialogText()).not.toContain(elsewhere);
    await screenUnder.answer({ type: 'unknown' }, at);
    expect(dialogText()).toContain(installed);
    expect(dialogText()).not.toContain(unknown);
    expect(screen.getAllByRole('status').map((entry) => entry.textContent)).toContain(elsewhere);
    // A problem on mini holds back nothing here.
    fireEvent.click(button('Done'), { detail: 1 });
    expect(screenUnder.dismissed()).toBe(1);

    choose(HOST_A);
    expect(screen.getByRole('alert').textContent).toContain(unknown);
    expect(dialogText()).not.toContain(elsewhere);
    expect(dialogText()).not.toContain(installed);
    // Seen, so leaving drops it.
    choose(HOST_B);
    expect(dialogText()).not.toContain(elsewhere);
    choose(HOST_A);
    expect(dialogText()).not.toContain(unknown);
  });

  it('says so over a review too', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    const at = screenUnder.port.requests.length - 1;
    choose(HOST_B);
    await open(screenUnder, 'Uninstall', uninstall);
    await screenUnder.answer(done, at);
    expect(within(screen.getByRole('alertdialog')).getAllByRole('status').map((entry) => entry.textContent))
      .toContain(elsewhere);
  });

  it('keeps the result when the connection changes under the review', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    screenUnder.push([{ ...mini, connectionNumber: '2' as DecimalU64 }, other]);
    await screenUnder.fail(new ManagementFailure('disconnected', 'unknown', 'changed'), 2);
    expect(screen.getByRole('alert').textContent).toContain('may or may not have been made');
  });
});

describe('a reconnect while a folder is typed', () => {
  const field = () => screen.getByTestId('plugins-folder') as HTMLInputElement;
  const again = { ...mini, connectionNumber: '2' as DecimalU64 };
  async function typing() {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    field().focus();
    fireEvent.change(field(), { target: { value: '/some/long' } });
    field().setSelectionRange(3, 3);
    return screenUnder;
  }
  function expectKept() {
    expect(field().value).toBe('/some/long');
    expect(document.activeElement).toBe(field());
    expect(field().selectionStart).toBe(3);
  }

  it('keeps the text, the focus and the caret', async () => {
    const screenUnder = await typing();
    screenUnder.push([again, other]);
    expectKept();
    await screenUnder.answer(listed());
    expectKept();
  });

  it('keeps them while the host is away', async () => {
    const screenUnder = await typing();
    screenUnder.push([away, other]);
    expectKept();
    expect(screen.queryByTestId('plugins-folder-review')).toBeNull();
    fireEvent.keyDown(field(), { key: 'Enter' });
    screenUnder.push([again, other]);
    expectKept();
    expect(screenUnder.port.ops()).toEqual(['list', 'list']);
  });

  it('keeps the text but not the focus once the user has left the field', async () => {
    const screenUnder = await typing();
    screen.getByTestId('plugins-host').focus();
    screenUnder.push([again, other]);
    expect(field().value).toBe('/some/long');
    expect(document.activeElement).toBe(screen.getByTestId('plugins-host'));
  });

  it('forgets the text for another host', async () => {
    await typing();
    fireEvent.change(screen.getByTestId('plugins-host'), { target: { value: HOST_B } });
    expect(field().value).toBe('');
  });
});

describe('the keyboard', () => {
  it('held key', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    screenUnder.hold(true);
    fireEvent.click(button('Uninstall'), { detail: 0 });
    await screenUnder.answer(review(uninstall));
    const confirm = screen.getByTestId('plugins-confirm');
    confirm.focus();
    fireEvent.click(confirm, { detail: 0 });
    expect(fireEvent.keyDown(confirm, { key: 'Enter', repeat: true })).toBe(false);
    fireEvent.click(button('Cancel'), { detail: 0 });
    expect(screenUnder.port.ops()).toEqual(['list', 'preview']);
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    fireEvent.keyUp(confirm, { key: 'Enter' });
    fireEvent.click(confirm, { detail: 0 });
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm']);
  });

  it('opens a folder review on Enter, and that Enter cannot confirm it', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    const field = screen.getByTestId('plugins-folder');
    fireEvent.change(field, { target: { value: '/path/to/plugin' } });
    fireEvent.keyDown(field, { key: 'Enter' });
    await screenUnder.answer(review(install({ target: hostTarget('acme') })));
    fireEvent.click(screen.getByTestId('plugins-confirm'), { detail: 0 });
    expect(screenUnder.port.ops()).toEqual(['list', 'preview']);
  });

  it('leaves the arrows to a notice only when it has text to scroll', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    await screenUnder.answer({ type: 'refused', code: 'busy', message: null });
    const notice = screen.getByRole('alert');
    const details = screen.getByRole('region', { name: 'Review details' });
    notice.focus();
    expect(press('ArrowDown')).toBe(false);
    expect(details.scrollTop).toBe(40);
    expect(document.activeElement).toBe(notice);

    Object.defineProperty(notice, 'scrollHeight', { configurable: true, value: 100 });
    Object.defineProperty(notice, 'clientHeight', { configurable: true, value: 40 });
    expect(press('ArrowDown')).toBe(true);
    expect(details.scrollTop).toBe(40);
  });

  it('moves between the list actions from a notice with nothing to scroll', async () => {
    const screenUnder = mount();
    await open(screenUnder, 'Uninstall', uninstall);
    click('Uninstall');
    await screenUnder.answer({ type: 'unknown' });
    await screenUnder.answer(listed());
    screen.getByRole('alert').focus();
    press('ArrowDown');
    expect(document.activeElement!.hasAttribute('data-plugins-option')).toBe(true);
  });

  it('starts the arrows after a press on the dialog text, and returns focus on Escape', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    expect(document.activeElement).toBe(screen.getByTestId('plugins-host'));
    const options = [...document.querySelectorAll<HTMLElement>('[data-plugins-option]')];
    screen.getByTestId('plugins-screen').focus();
    press('ArrowDown');
    expect(document.activeElement).toBe(options[0]);
    press('ArrowUp');
    expect(document.activeElement).toBe(options.at(-1));
    press('ArrowDown');
    expect(document.activeElement).toBe(options[0]);
    screen.getByRole('region', { name: 'Plugin list' }).focus();
    press('ArrowDown');
    expect(document.activeElement).toBe(options[0]);
    (document.activeElement as HTMLElement).blur();
    press('ArrowDown');
    expect(document.activeElement).toBe(options[0]);

    const opener = button('Uninstall');
    fireEvent.click(opener, { detail: 1 });
    await screenUnder.answer(review(uninstall));
    const body = screen.getByRole('region', { name: 'Review details' });
    screen.getByTestId('plugins-review').focus();
    press('ArrowDown');
    expect(body.scrollTop).toBe(40);
    expect(document.activeElement).toBe(body);
    press('Escape');
    expect(document.activeElement).toBe(opener);
    press('Escape');
    expect(screenUnder.dismissed()).toBe(1);
  });

  it('keeps Tab inside the dialog', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    button('Done').focus();
    press('Tab');
    expect(document.activeElement).toBe(screen.getByTestId('plugins-host'));
    press('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(button('Done'));
  });
});

describe('the panels an update makes ask again', () => {
  const hash = (letter: string) => letter.repeat(64);
  const updated = (change: Partial<UpdatedPanels> = {}): UpdatedPanels => ({
    panels: [
      { space: '/work/site', panel: 'prs', title: 'Pull requests', manifest_hash: hash('a'), approved_hash: hash('e') },
      { space: '/work/api', panel: 'runs', title: 'Runs', manifest_hash: hash('b'), approved_hash: hash('e') },
    ],
    more: 0, commands: [], tools: [], kinds: [], pages: false, ...change,
  });
  const approve = {
    type: 'approve_panels',
    panels: [
      { space: '/work/site', panel: 'prs', manifest_hash: hash('a'), approved_hash: hash('e') },
      { space: '/work/api', panel: 'runs', manifest_hash: hash('b'), approved_hash: hash('e') },
    ],
  };
  const update = install({
    target: hostTarget('github'), release: '2.3.0', action: { type: 'update', from: '2.2.1' },
    sources: [source({ state: 'approved' })],
  });
  const updatedDone: PluginOutcome = { type: 'done', release: '2.3.0', guidance: null, needs_approval: false };
  const choice = () => screen.getByTestId('plugins-approve-panels') as HTMLInputElement;

  async function openUpdate(screenUnder: Mounted, offered: UpdatedPanels | null = updated(), body = update) {
    await screenUnder.answer(listed());
    click('Review update');
    await screenUnder.answer(review(body, OFFER, offered));
  }

  it('are named with their spaces, and stay as they are unless chosen', async () => {
    const screenUnder = mount();
    await openUpdate(screenUnder);
    expect(choice().checked).toBe(false);
    expect(choice().labels![0]!.textContent).toBe('Also approve the 2 panels you already use');
    expect(screen.getByRole('list', { name: 'Panels you already use' }).textContent)
      .toBe('Pull requests · /work/siteRuns · /work/api');
    expect(dialogText()).toContain('Without this, each of them asks for your approval after the update.');
    click('Update');
    await screenUnder.answer(updatedDone);
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list']);
  });

  it('are approved after the update with the hashes shown, and the button says so', async () => {
    const screenUnder = mount();
    await openUpdate(screenUnder);
    fireEvent.click(choice());
    click('Update and approve 2 panels');
    expect(screenUnder.request().op).toEqual({ type: 'confirm', offer: OFFER });
    await screenUnder.answer(updatedDone);
    expect(screenUnder.request().op).toEqual(approve);
    // Nothing closes the review between the two.
    press('Escape');
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    await screenUnder.answer({ type: 'panels_approved', not_approved: [] });
    expect(screen.getByText('Installed github 2.3.0.')).toBeTruthy();
    expect(screen.getByText('Approved 2 panels.')).toBeTruthy();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'approve_panels', 'list']);
  });

  it('the button counts sources, tools and panels', async () => {
    const screenUnder = mount();
    await openUpdate(screenUnder, updated({ panels: updated().panels.slice(0, 1) }), {
      ...update, sources: [source(), server({ state: 'add_tools' })],
    });
    expect(choice().labels![0]!.textContent).toBe('Also approve the panel you already use');
    fireEvent.click(choice());
    expect(button('Update and approve 1 source, 2 tools and 1 panel')).toBeTruthy();
    fireEvent.click(choice());
    expect(button('Update and approve 1 source and 2 tools')).toBeTruthy();
  });

  it('what the update newly allows stands above the choice, written out', async () => {
    const screenUnder = mount();
    await openUpdate(screenUnder, updated({
      commands: ['gh\u202E-save'], tools: ['linear/save_issue'], kinds: ['github/pr'], more: 3,
      panels: [{ space: '/a\nb', panel: 'x', title: 'T\u202Ex', manifest_hash: hash('c'), approved_hash: hash('e') }],
    }));
    const added = screen.getByRole('list', { name: 'New with the update' });
    expect([...added.children].map((row) => row.textContent)).toEqual([
      'CLI sources they can run: gh\\u{202E}-save', 'MCP tools they can call: linear/save_issue', 'Changed kinds: github/pr',
    ]);
    expect(added.compareDocumentPosition(choice()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(dialogText()).toContain('T\\u{202E}x · /a\\nb');
    // Beside the choice, not below a long list.
    const more = screen.getByText("3 more aren't included and still ask for your approval.");
    expect(more.previousElementSibling).toBe(choice().closest('label'));
  });

  it.each<[string, Partial<UpdatedPanels>]>([
    ['nothing else is new', {}], ['more is new', { commands: ['gh-save'] }],
  ])('says above the choice that a page runs code, when %s', async (_name, change) => {
    const screenUnder = mount();
    await openUpdate(screenUnder, updated({ pages: true, ...change }));
    const line = screen.getByText(PAGE_LINE);
    expect(line.compareDocumentPosition(choice()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    cleanup();
    const other = mount();
    await openUpdate(other, updated(change));
    expect(screen.queryByText(PAGE_LINE)).toBeNull();
  });

  it('a new review starts without the choice, and one that names no panel has none', async () => {
    const screenUnder = mount();
    await openUpdate(screenUnder);
    fireEvent.click(choice());
    click('Cancel');
    click('Review update');
    await screenUnder.answer(review(update, OFFER, updated()));
    expect(choice().checked).toBe(false);
    click('Cancel');
    click('Review update');
    await screenUnder.answer(review(update));
    expect(screen.queryByTestId('plugins-approve-panels')).toBeNull();
  });

  it.each<[string, PluginOutcome]>([
    ['partial', { type: 'partial', message: 'Half of it.', plugin_changed: true, sources_changed: false }],
    ['unknown', { type: 'unknown' }],
    ['refused', { type: 'refused', code: 'changed', message: null }],
  ])('approves nothing when the update ends %s', async (_name, outcome) => {
    const screenUnder = mount();
    await openUpdate(screenUnder);
    fireEvent.click(choice());
    click('Update and approve 2 panels');
    await screenUnder.answer(outcome);
    expect(screen.getByRole('alert')).toBeTruthy();
    expect(screenUnder.port.ops()).toEqual(['list', 'preview', 'confirm', 'list']);
  });

  it('names each panel that was left, with the reason', async () => {
    const screenUnder = mount();
    await openUpdate(screenUnder, updated({
      panels: [...updated().panels, { space: '/work/api', panel: 'issues', title: 'Issues', manifest_hash: hash('d'), approved_hash: hash('e') }],
    }));
    fireEvent.click(choice());
    click('Update and approve 3 panels');
    await screenUnder.answer(updatedDone);
    await screenUnder.answer({
      type: 'panels_approved', not_approved: [
        { space: '/work/site', panel: 'prs', reason: 'changed' }, { space: '/work/api', panel: 'runs', reason: 'approval_changed' },
      ],
    });
    expect([...screen.getByRole('alert').querySelectorAll('p')].map((line) => line.textContent)).toEqual([
      'Installed github 2.3.0.', 'Approved 1 of 3 panels. Not approved:',
      'Pull requests · /work/site: it changed since it was shown.', 'Runs · /work/api: another version was approved since it was shown, so more may be new. Review it again.',
    ]);
  });

  it.each<[string, PluginOutcome | Error, string[]]>([
    ['a failed write', { type: 'refused', code: 'refused', message: 'The disk is full.' },
      ["Its panels weren't approved.", "Can't do that on mini.", 'The disk is full.']],
    ['a busy host', { type: 'refused', code: 'busy', message: null },
      ["Its panels weren't approved.", 'Another plugin change is in progress on mini. Try again in a moment.']],
    ['a lost answer', new ManagementFailure('disconnected', 'unknown', 'gone'),
      ['Combine lost contact before mini answered. The change may or may not have been made. Check the list.']],
    ['a changed connection', new ManagementFailure('host_changed', 'not_sent', 'gone'),
      ["Its panels weren't approved.", "mini's connection changed. Nothing was sent. Review it again."]],
  ])('says the update was made when the approval meets %s', async (_name, answer, lines) => {
    const screenUnder = mount();
    await openUpdate(screenUnder);
    fireEvent.click(choice());
    click('Update and approve 2 panels');
    await screenUnder.answer(updatedDone);
    if (answer instanceof Error) await screenUnder.fail(answer);
    else await screenUnder.answer(answer);
    expect([...screen.getByRole('alert').querySelectorAll('p')].map((line) => line.textContent))
      .toEqual(['Installed github 2.3.0.', ...lines]);
  });

  it('a connection lost after the update leaves the panels to the list', async () => {
    const screenUnder = mount();
    await openUpdate(screenUnder);
    fireEvent.click(choice());
    click('Update and approve 2 panels');
    const confirm = screenUnder.port.requests.length - 1;
    screenUnder.push([{ ...mini, connectionNumber: '9' as DecimalU64 }, other]);
    await screenUnder.answer(updatedDone, confirm);
    expect(screenUnder.port.ops()).not.toContain('approve_panels');
    expect(screen.getByRole('alert').textContent)
      .toBe("Installed github 2.3.0.Its panels weren't approved.mini's connection changed. The panels still wait for your approval.");
  });

  it('a folder update approves the panels and still offers its sources', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed());
    fireEvent.change(screen.getByTestId('plugins-folder'), { target: { value: '/work/github' } });
    fireEvent.click(screen.getByTestId('plugins-folder-review'), { detail: 1 });
    await screenUnder.answer(review({ ...update, sources: [source()] }, OFFER, updated()));
    fireEvent.click(choice());
    click('Update and approve 2 panels');
    await screenUnder.answer({ ...updatedDone, needs_approval: true } as PluginOutcome);
    await screenUnder.answer({ type: 'panels_approved', not_approved: [] });
    expect(dialogText()).toContain('Installed github 2.3.0. Its sources need your attention.Approved 2 panels.');
    expect(screen.getByTestId('plugins-notice-review')).toBeTruthy();
  });

  it('are offered in the list after an update made without them', async () => {
    const screenUnder = mount();
    const waiting = listed({ installed: [plugin('github', { updated_panels: updated({ commands: ['gh-save'] }) })] });
    await screenUnder.answer(waiting);
    expect(document.querySelector('[data-plugin]')!.textContent)
      .toContain('It was updated, so 2 panels you use ask for your approval again.');
    click('Approve panels');
    // The list told all there is to show.
    expect(screenUnder.port.ops()).toEqual(['list']);
    expect(screen.getByRole('alertdialog', { name: 'Approve updated panels of github 2.2.1?' })).toBeTruthy();
    expect(document.activeElement).toBe(button('Cancel'));
    expect(dialogText()).toContain('These panels were approved before. Since then only the plugin was updated.');
    expect(dialogText()).toContain('CLI sources they can run: gh-save');
    expect(dialogText()).toContain('Runs · /work/api');
    click('Cancel');
    expect(document.activeElement).toBe(button('Approve panels'));
    click('Approve panels');
    click('Approve 2 panels');
    expect(screenUnder.request().op).toEqual(approve);
    await screenUnder.answer({ type: 'refused', code: 'busy', message: null });
    expect(screen.getByRole('alert').textContent).toBe('Another plugin change is in progress on mini. Try again in a moment.');
    click('Approve 2 panels');
    await screenUnder.answer({ type: 'panels_approved', not_approved: [] });
    expect(screen.getByText('Approved 2 panels.')).toBeTruthy();
    expect(screenUnder.port.ops()).toEqual(['list', 'approve_panels', 'approve_panels', 'list']);
  });

  it('the key that opened the approval cannot give it', async () => {
    const screenUnder = mount();
    await screenUnder.answer(listed({ installed: [plugin('github', { updated_panels: updated() })] }));
    screenUnder.hold(true);
    fireEvent.click(button('Approve panels'), { detail: 0 });
    fireEvent.click(button('Approve 2 panels'), { detail: 0 });
    expect(screenUnder.port.ops()).toEqual(['list']);
  });
});
