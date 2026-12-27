import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { PanelPort } from '../../src/ipc/port';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import type { PanelSummary, Worktree, WorktreeCount } from '../../src/model/panels';
import { DataPanel } from '../../src/panels/DataPanel';
import type { PageAttempts } from '../../src/panels/laterPages';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { file } from '../support/diffPanel';
import { CHANGES_PANEL, DIFF_KIND, changesAnnouncement, changesPage, changesSummary } from '../support/localChanges';

const QUERY = new URLSearchParams(location.search);
const HOUR = 3_600_000;
const NOW = Date.now();
const WHAT = ['login', 'retry-after-timeout', 'panel-sets', 'long-name-that-says-everything-the-branch-is-for-and-more', 'images', 'inbox', 'tokens'];
const trees: Worktree[] = [
  { path: '/home/ann/projects/bakery', branch: 'main', commit: '1a2b3c4d5e', changedMs: NOW - 3 * HOUR, locked: false, own: true },
  ...Array.from({ length: 35 }, (_, i): Worktree => {
    const name = `${WHAT[i % WHAT.length]!}-${i + 1}`;
    return {
      path: i % 3 === 0 ? `/private/tmp/review-${name}` : `/home/ann/projects/bakery-${name}`,
      branch: i % 6 === 5 ? null : `feat/${name}`, commit: `9c${i.toString(16).padStart(2, '0')}77ab10`,
      changedMs: NOW - i * i * HOUR / 2 - 90_000, locked: i === 4, own: false,
    };
  }),
];
/** Edited since git last wrote there, which only a look at the files tells. */
const edited = new Map([[trees[18]!.path, NOW - 60_000], [trees[27]!.path, NOW - 25 * 60_000]]);
const residents = [
  { name: 'claude', cwd: trees[18]!.path },
  { name: 'claude', cwd: '/tmp/review-login-1' }, { name: 'codex', cwd: '/home/ann/projects/bakery-panel-sets-3/app' },
  { name: 'zsh', cwd: '/home/ann/projects/bakery' }, { name: 'claude', cwd: '/home/ann/projects/bakery' }, { name: 'codex', cwd: '/home/ann/projects/bakery' },
];
const gone = QUERY.has('gone');
const shown = gone ? '/home/ann/projects/bakery-old-idea' : trees[2]!.path;
/** Every list after the first leaves three of the others out. */
const cut = QUERY.has('cut');
let lists = 0;
let ended: (() => void) | undefined;
const port = {
  onPanelsEvent: async () => () => undefined,
  fetchResult: async () => changesPage('/s', '10', [file(1, 14), file(2, 30)]),
  fetchKind: async () => DIFF_KIND,
  requestPanelRefresh: () => new Promise(() => undefined),
  saveSetting: () => new Promise(() => undefined),
  reportRender: async () => true,
  listWorktrees: async () => {
    lists += 1;
    return cut && lists > 1 ? { worktrees: trees.filter((_, i) => i === 0 || i > 3), leftOut: 3 } : { worktrees: trees, leftOut: 0 };
  },
  chooseWorktree: () => new Promise(() => undefined),
  // As a host answers: one at a time, a sixth of a second for a time and more for the files.
  countWorktree: (_host: HostId, _space: string, _panel: string, path: string | null, files: boolean) => new Promise<WorktreeCount>((resolve) => {
    ended?.();
    if (path === null) return resolve({ type: 'stopped' });
    const at = trees.findIndex((each) => each.path === path);
    const timer = setTimeout(() => {
      ended = undefined;
      resolve(at === 7 ? { type: 'problem', code: 'changes_failed', message: 'git took too long.' }
        : { type: 'count', files: !files ? null : at % 4 === 3 ? 0 : (at * 7) % 40, changedMs: edited.get(path) ?? trees[at]!.changedMs });
    }, files ? 420 : 170);
    ended = () => {
      clearTimeout(timer);
      resolve({ type: 'stopped' });
    };
  }),
} as unknown as PanelPort;

const announcement = gone ? null : changesAnnouncement('10', { worktree: shown, branch: trees[2]!.branch });
const base = changesSummary(announcement);
const summary = {
  ...base, plugin: { ...base.plugin!, worktree: shown },
  ...(gone ? { state: 'failed', error: { code: 'changes_failed', message: 'This worktree is gone. Choose another one.' } } : {}),
} as PanelSummary;
const attempts = {
  canAuto: () => false, startAuto: () => false, startButton: () => true, isLive: () => true, currentFirstPage: () => announcement,
} as unknown as PageAttempts;

if (QUERY.has('light')) {
  applyLookToRoot(document.documentElement, resolveLook({
    settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
  }));
}
createRoot(document.getElementById('root')!).render(
  <div className="tile" style={{ width: Number(QUERY.get('width') ?? 860), height: Number(QUERY.get('height') ?? 620) }}>
    <div className="tile-content" style={{ height: '100%' }}>
      <DataPanel hostId={'h' as HostId} space="/s" panelId={CHANGES_PANEL} focused session={1} nativeSession={'7' as DecimalU64}
        port={port} pageAttempts={attempts} connected settings={{ state: 'loaded', values: new Map(), reason: null }} storedView={null}
        reviews={{ announced: null, plugins: null }} residents={residents} entry={{ kind: 'listed', summary }} />
    </div>
  </div>,
);
if (!QUERY.has('closed')) {
  setTimeout(() => {
    const start = performance.now();
    document.querySelector<HTMLElement>('.changes-worktree')!.click();
    const look = () => {
      if (document.querySelectorAll('[data-worktree]').length < trees.length) return void requestAnimationFrame(look);
      requestAnimationFrame(() => {
        document.title = `${trees.length} names in ${Math.round(performance.now() - start)} ms`;
      });
    };
    look();
  }, 700);
}
