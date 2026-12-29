import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { PluginManagementPort } from '../../src/ipc/port';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import type { DecimalU64 } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import type {
  InstalledPlugin, PluginOp, PluginOutcome, SourceReview, UpdatedPanels,
} from '../../src/model/pluginManagement';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { Plugins } from '../../src/shell/Plugins';
import { HOST_A, host, snapshot } from '../support/snapshots';

const QUERY = new URLSearchParams(location.search);
const SHOW = QUERY.get('show') ?? 'list';
applyLookToRoot(document.documentElement, resolveLook({
  settings: { version: 1, theme: QUERY.has('light') ? 'paper' : SETTINGS_DEFAULTS.theme }, herdr: null, systemDark: true, isFontAvailable: () => true,
}));

const hostScope = (name: string) => ({ name, scope: { type: 'host' as const } });
const panel = (space: string, id: string, title: string) => ({ space, panel: id, title, manifest_hash: 'ab'.repeat(32), approved_hash: 'ba'.repeat(32) });
const some: UpdatedPanels = {
  panels: [
    panel('/srv/projects/bakery', 'prs', 'Pull requests'), panel('/srv/projects/bakery', 'issues', 'Issues'),
    panel('/srv/projects/shop-with-a-long-name/services/checkout', 'detail', 'Pull request detail'),
  ],
  more: 0, commands: ['github-file'], tools: ['tracker/save_issue'], kinds: ['github/pr-list'], pages: false,
};
const many: UpdatedPanels = {
  panels: Array.from({ length: 64 }, (_, i) => panel(`/srv/projects/app-${Math.floor(i / 4)}`, `p${i}`, `Panel ${i + 1}`)),
  more: 9, commands: [], tools: [], kinds: [], pages: true,
};
const updated = SHOW === 'many' ? many : some;

const plugin = (name: string, change: Partial<InstalledPlugin> = {}): InstalledPlugin => ({
  target: hostScope(name), release: '2.3.0', plugin_hash: 'cc'.repeat(32), project: 'not_project', copy: { type: 'good' }, update: null,
  needs_approval: [], needs_approval_count: 0, not_set_up: 0, missing_programs: [], updated_panels: null, ...change,
});
const source = (label: string, command: string, change: Partial<SourceReview> = {}): SourceReview => ({
  kind: 'cli', label, state: 'approved', command, url: null, cwd: null, details: ['output: json; timeout: 8000 ms; ttl: 10000 ms'],
  env_names: [], bearer_env: null, tools: [], dropped_tools: [], used_by: [], added: false, ...change,
});

const listed: PluginOutcome = {
  type: 'listed', starters: [{ name: 'tracker', release: '1.0.1' }], starters_missing: false, settings_unusable: false,
  installed: [
    plugin('github', SHOW === 'waiting' ? { release: '2.4.0', updated_panels: updated } : { update: '2.4.0' }),
    plugin('linear', { release: '1.1.0', missing_programs: [{ name: '/usr/local/bin/gh', sign_in: null, found: '/opt/homebrew/bin/gh' }] }),
    plugin('jira', { release: '2.1.0', update: '2.1.1', missing_programs: [{ name: 'acli', sign_in: 'acli jira auth login', found: null }] }),
    plugin('deploys', {
      release: '1.0.0', missing_programs: [{ name: '/usr/local/bin/deploys', sign_in: null, found: null }],
      needs_approval: ['deploys-list', 'deploys-log'], needs_approval_count: 2,
    }),
    plugin('notes', { release: '0.3.0', not_set_up: 2 }),
  ],
};
const review: PluginOutcome = {
  type: 'review', offer: '1' as DecimalU64, updated_panels: updated,
  review: {
    type: 'install', target: hostScope('github'), release: '2.4.0', action: { type: 'update', from: '2.3.0' }, old_copy_unusable: false,
    panels: ['Issues', 'Pull requests', 'Pull request detail'].map((title) => ({ title, added: false })), removed_panels: [], removed_sources: [],
    sources: [source('github-prs', "gh pr list --state open --json 'number,title'"), source('github-file', "gh api 'repos/{repo}/contents/{path}'", { state: 'add', added: true })],
    unchecked: [], files: [{ path: 'plugin.json', hash: 'cd'.repeat(32), change: 'changed' }], skipped: [], plugin_hash: 'ef'.repeat(32),
    notes: [{ type: 'kinds_changed', kinds: ['github/pr-list'] }],
  },
};

function answer(op: PluginOp): PluginOutcome {
  switch (op.type) {
    case 'list':
      return listed;
    case 'preview':
      return review;
    case 'confirm':
      return { type: 'done', release: '2.4.0', guidance: null, needs_approval: false };
    case 'approve_panels':
      return { type: 'panels_approved', not_approved: op.panels.slice(0, 2).map(({ space, panel: id }, i) => ({ space, panel: id, reason: i === 0 ? 'changed' : 'gone' })) };
  }
}
const port: PluginManagementPort = { hostsChanged: () => undefined, request: async (_target, op) => answer(op) };
const hosts = snapshot([host('studio', HOST_A, { kind: 'connected' }, [], { id: 'herdr-core', instance: 'a' })]);

createRoot(document.getElementById('root')!).render(
  <Plugins initialHost={HOST_A} initialReview={null} snapshot={hosts} currentHosts={() => hosts} isOpen={() => true}
    enterHeld={() => false} port={port} onDismiss={() => undefined} />,
);

/** What `find` gives once the screen shows it. */
async function shown<T>(find: () => T | null | undefined): Promise<T> {
  for (;;) {
    const found = find();
    if (found != null) return found;
    await new Promise((resolve) => { setTimeout(resolve, 20); });
  }
}
async function press(name: string) {
  (await shown(() => [...document.querySelectorAll('button')].find((button) => button.textContent?.startsWith(name)))).click();
}
async function play() {
  if (SHOW === 'list') return;
  if (SHOW === 'waiting') return QUERY.has('open') ? press('Approve panels') : undefined;
  await press('Review update');
  if (SHOW === 'update') return;
  (await shown(() => document.querySelector<HTMLInputElement>('[data-testid="plugins-approve-panels"]'))).click();
  if (SHOW === 'left') await press('Update and approve');
}
void play();
