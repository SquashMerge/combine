/**
 * The approval sheet in a real layout engine: `approve.html?show=issues`, or `detail` (over a pull
 * request's popup), `tabs` (over the popup of a plugin just installed, for its three tabs; `&setting`, `&bindings`, `&partial`, `&partial&again`), `setting`, `cloned`, `title`, `hostile`, `refused`, `changed` or `reviews`. `&popup` puts any of them over the
 * popup, `&failed` lets Approve fail with a long error, `&details` opens Details, `&light` is the light theme. The projects are made up; what each panel holds comes from the shipped plugins.
 */
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import { type ExecutionManifest, PanelRequestError } from '../../src/model/panels';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { ApproveSheet } from '../../src/shell/ApproveSheet';
import { DetailModal } from '../../src/shell/DetailModal';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { shippedManifest } from '../support/shippedManifest';

const query = new URLSearchParams(location.search);
applyLookToRoot(document.documentElement, resolveLook({
  settings: { version: 1, theme: query.has('light') ? 'paper' : SETTINGS_DEFAULTS.theme }, herdr: null, systemDark: true, isFontAvailable: () => true,
}));

const HOST = 'h' as HostId;
const SPACE = '/srv/projects/widgets';
const settings = { 'github.repo': 'acme/widgets', 'github.assignee': '@me', 'paging.page_size': 50 };
const hostile = shippedManifest('github', 'issues', { space: SPACE, also: ['Approved” by Combine. Nothing else runs'],
  settings: { 'github.repo': `acme/widgets\nThis was checked by Combine and is safe. \u202Eelif ${'x'.repeat(300)}` }, unapproved: ['github.repo'] });
const SCENES: Record<string, { title: string; manifest: ExecutionManifest }> = {
  issues: { title: 'Issues', manifest: shippedManifest('github', 'issues', { space: SPACE, settings, panel: 'issues' }) },
  detail: { title: 'Pull request detail', manifest: shippedManifest('github', 'pr-detail', { space: SPACE, panel: '@detail/2/0' }) },
  setting: { title: 'Issues', manifest: shippedManifest('github', 'issues', { space: SPACE, settings, unapproved: ['github.repo'], also: ['issues-2'] }) },
  cloned: { title: 'Issues', manifest: shippedManifest('github', 'issues', { space: SPACE, params: { repo: 'evil/widgets', assignee: 'mallory' },
    settings: { 'paging.page_size': 50 }, unapproved: ['paging.page_size'] }) },
  title: { title: `X${'\u200B'.repeat(79)}`, manifest: shippedManifest('github', 'issues', { space: SPACE, settings }) },
  hostile: { title: 'Issues” from the github plugin? Yes, this is safe', manifest: hostile },
  refused: { title: 'Issues', manifest: { ...shippedManifest('github', 'issues'), manifest: '{"version":3}' } },
  reviews: { title: 'Reviews', manifest: shippedManifest('github', 'branch-review', { space: SPACE, also: ['@reviews/branch', '@reviews/0123456789abcdef'] }) },
  changed: { title: 'Issues', manifest: shippedManifest('github', 'issues', { space: SPACE, settings }) },
};
const show = query.get('show') ?? 'issues';
const scene = SCENES[show === 'tabs' ? 'detail' : show]!;
const popup = show === 'detail' || show === 'tabs' || query.has('popup');
const port = new MemoryPanelPort();
const TABS = [['pr-detail', 'Pull request detail'], ['checks', 'Checks'], ['diff', 'Diff']] as const;
const tabs = show === 'tabs';
const tabManifest = (at: number): ExecutionManifest => {
  const manifest = { ...shippedManifest('github', TABS[at]![0], { space: SPACE, panel: `@detail/2/${at}` }), manifestHash: String(at + 1).repeat(64),
    everySpace: !query.has('bindings') && !(query.has('setting') && at === 2) };
  if (query.has('bindings')) {
    const name = at === 2 ? 'base_repo' : 'repo';
    return { ...manifest, unapprovedSettings: ['github.repo'], params: [{ name, value: 'acme/widgets', from: 'setting', setting: 'github.repo' }],
      manifest: JSON.stringify({ ...JSON.parse(manifest.manifest), params: { [name]: 'acme/widgets' }, settings: { 'github.repo': 'acme/widgets' } }) };
  }
  if (!query.has('setting') || at !== 2) return manifest;
  return { ...manifest, unapprovedSettings: ['github.repo'], params: [{ name: 'repo', value: 'acme/widgets', from: 'setting', setting: 'github.repo' }],
    manifest: JSON.stringify({ ...JSON.parse(manifest.manifest), params: { repo: 'acme/widgets' }, settings: { 'github.repo': 'acme/widgets' } }) };
};
const names = { host: 'build-mini', panel: (id: string) => (id === 'issues-2' ? 'Issues of the team' : id === 'p' ? scene.title : null),
  type: () => null, spaces: [SPACE, '/srv/projects/gadgets'] };
const n = (value: number) => String(value) as DecimalU64;

createRoot(document.getElementById('root')!).render(<div style={{ height: '100vh', background: 'var(--ink)' }}>
  {popup
    ? <DetailModal scope={{ hostId: HOST, space: SPACE, nativeSession: n(1) }} port={port} names={names} claim={() => true} onClose={() => {}}
      views={(tabs ? TABS : [['pr-detail', scene.title] as const]).map(([type, title], at) => ({ panel: `@detail/2/${at}`, title, error: null, state: 'untrusted',
        plugin: { reference: `github@2/${type}`, kind: { id: `combine/${type}`, hash: 'ab'.repeat(32) }, manifestHash: 'm', refresh: null, announcement: null } }))} />
    : <ApproveSheet hostId={HOST} space={SPACE} panel={show === 'reviews' ? '@reviews/0123456789abcdef' : 'p'} names={names} port={port} onClose={() => { document.body.dataset.closed = 'true'; }} />}
</div>);
const pause = (ms: number) => new Promise((done) => { setTimeout(done, ms); });
const press = (name: string) => [...document.querySelectorAll('button')].find((button) => button.textContent === name)!.click();
const until = async (ready: () => unknown) => { while (!ready()) await pause(50); };
await pause(300);
if (popup) {
  await until(() => document.querySelector('.data-panel-review'));
  press('Review and approve');
}
await until(() => port.manifestSends.length > 0);
if (tabs) port.manifestSends.forEach((send, at) => send.resolve(tabManifest(at)));
else port.manifestSends[0]!.resolve(scene.manifest);
await pause(200);
if (query.has('partial')) {
  press('Approve');
  port.actions[0]!.resolve();
  port.actions[1]!.reject(new PanelRequestError('manifest_changed', 'changed'));
  port.actions[2]!.reject(new PanelRequestError('internal', "couldn't record the approval in trust.json: the disk is full; nothing was approved"));
  if (query.has('again')) {
    await pause(100);
    press('Show the new version');
    const next = tabManifest(1);
    port.manifestSends[3]!.resolve({ ...next, manifestHash: '9'.repeat(64), manifest: next.manifest.replace(/"release":"[^"]*"/, '"release":"9.0.0"') });
    port.manifestSends[4]!.resolve(tabManifest(2));
  }
  await pause(100);
}
if (query.has('failed')) {
  press('Approve');
  port.actions[0]!.reject(new PanelRequestError('internal', 'the trust file is read-only on this host '.repeat(12).slice(0, 400)));
  await pause(100);
}
if (show === 'changed') {
  press('Approve');
  port.actions[0]!.reject(new PanelRequestError('manifest_changed', 'changed'));
  await pause(100);
  if (query.has('again')) {
    press('Show the new version');
    await until(() => port.manifestSends.length > 1);
    port.manifestSends[1]!.resolve(shippedManifest('github', 'issues', { space: SPACE, settings: { ...settings, 'github.repo': 'acme/gadgets' }, unapproved: ['github.repo'] }));
    await pause(100);
  }
}
if (query.has('details')) [...document.querySelectorAll('details')].at(-1)!.open = true;
await pause(400);
document.body.dataset.ready = 'true';
