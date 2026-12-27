/**
 * All fields of a record in a real layout engine: `?view=table`, `diffs`, `detail`, `rows`, `log` or `object`, `popup` for the detail popup of a pull request with a comment that isn't sent (`&single` without its diff), `&light`, `&open` for
 * the second row's sheet, and `&menu`. Real keys and clicks can be sent to it, which jsdom has none of.
 */
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import diffKind from '../../../../crates/combined/src/core/kinds/diff.json';
import detailKind from '../../../../crates/combined/src/core/kinds/issue-detail.json';
import listKind from '../../../../crates/combined/src/core/kinds/issue-list.json';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { DetailView, PanelEntry } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { showActiveRecord } from '../../src/panels/RecordSheet';
import { DetailModal } from '../../src/shell/DetailModal';
import { DetailCommentStore } from '../../src/shell/useDetailComments';
import { files } from '../support/diffPanel';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryPromptPort } from '../support/memoryPromptPort';

const query = new URLSearchParams(location.search);
/** An issue with many comments, which the popup scrolls as a whole, and a list of diffs. */
class PopupPort extends MemoryPanelPort {
  override async fetchResult(_host: HostId, space: string, panel: string, resultId: DecimalU64) {
    const diff = panel.endsWith('1');
    const list = diff ? SCENES.diffs.records : [{ ...DETAIL, comments_total: 30,
      comments: Array.from({ length: 30 }, (_, at) => ({ author: 'grace', created_at: '2026-12-21T10:00:00Z', body_markdown: `Seen here as well, for the ${at + 1}. time.` })) }];
    return { space, panel, resultId, descriptorHash: 'h', kindHash: `${diff ? 'cd' : 'ab'}`.repeat(32),
      descriptor: parseDescriptor({ record_type: diff ? diffKind.record : detailKind.record })!,
      result: parseResult({ records: list })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64 };
  }
  override async fetchKind(_host: HostId, hash: string) { return (hash.startsWith('cd') ? diffKind : detailKind) as unknown as JsonObject; }
}

function Popup() {
  const [open, setOpen] = useState(true);
  const [popupPort] = useState(() => new PopupPort());
  const [store] = useState(() => new DetailCommentStore(new MemoryPromptPort()));
  const [views] = useState((): DetailView[] => [detailKind.record, diffKind.record].slice(0, query.has('single') ? 1 : 2).map((recordType, at) => ({
    panel: `@detail/2/${at}`, title: at === 0 ? 'Issue' : 'Diff', error: null, state: 'validated',
    plugin: { reference: `acme@1/v${at}`, kind: { id: `acme/v${at}`, hash: (at === 0 ? 'ab' : 'cd').repeat(32) }, manifestHash: 'm', refresh: { policy: 'manual', intervalSecs: null },
      announcement: { resultId: `${at + 1}` as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64, descriptorHash: 'h', recordType, bytes: 9, records: 1,
        errors: 0, recordsCapped: false, asOfMs: Date.now(), finishedMs: Date.now(), mark: 'current', subject: { id: 'pr/12', label: 'acme/widgets#12' } } },
  })));
  return open ? <DetailModal scope={{ hostId: 'h' as HostId, space: '/work', nativeSession: '1' as DecimalU64 }} views={views} port={popupPort}
    claim={() => true} onClose={() => setOpen(false)} comments={{ store, space: () => ({ terminals: [], agents: [],
      session: { connectionNumber: '1' as DecimalU64, instance: 'c' }, instance: 'c', lastAgent: null }) }} /> : <p>The popup is closed.</p>;
}

const NAMES = ['Export stops at the first empty row', 'Dark theme keeps the old accent after a restart', 'Search ignores accents in titles',
  'Undo after a paste restores the wrong selection', 'Tooltips cover the button they describe', 'Slow start with many workspaces'];
const issue = (id: number): JsonObject => ({
  ref: { backend: 'jira', site: 'tracker.example', scope: 'ACME', id: `ACME-${id}` },
  title: NAMES[id % NAMES.length]!, state: id % 3 === 0 ? 'Closed' : 'Open', native_state: 'In triage', priority: 'High', native_priority: '2 - High',
  assignees: ['ada', 'grace'], labels: ['editor', 'regression'], updated_at: '2026-12-20T09:30:00Z', url: `https://tracker.example/browse/ACME-${id}`,
  links: [], ext: { jira: { issue_type: 'Bug', sprint: null, story_points: 3, components: [{ name: 'Editor', lead: { name: 'ada', active: true } }] } },
});
const DETAIL: JsonObject = { issue: issue(12), body_markdown: '## Steps\n\n1. Open a sheet\n2. Export it\n\nIt stops at row 40.',
  comments: [{ author: 'grace', created_at: '2026-12-21T10:00:00Z', body_markdown: 'Seen here as well.' }], comments_total: 1 };
const SCENES = {
  table: { kind: listKind, records: Array.from({ length: 60 }, (_, at) => issue(at + 1)) },
  diffs: { kind: diffKind, records: files(6, 40).map((file) => ({ ...file, status: 'Modified', binary: false, additions: 4, deletions: 4, truncated: false })) },
  detail: { kind: detailKind, records: [DETAIL] },
  object: { kind: null, type: 'combine/object@1', records: [
    { title: 'Release 4.2', fields: [{ label: 'State', value: 'Rolled out' }, { label: 'Started', value: '2026-12-20T09:30:00Z' }, { label: 'Page', value: 'https://deploy.example/releases/42' },
      { label: 'Checks', value: { unit: 'passed', browser: { safari: 'passed', chrome: 'passed', retries: { safari: 1 } } } }, { label: 'Hosts', value: ['web-1', 'web-2', 'web-3'] }, { label: 'Rolled back', value: null }] },
    { title: 'Notes', fields: [{ label: 'Reviewed by', value: 'ada' }, { label: 'Reviewed by', value: 'grace' }, { label: 'Changes', value: 'Faster export.\nThe grid keeps its scroll after a paste.' }] }] },
  rows: { kind: null, type: 'combine/row@1', records: Array.from({ length: 40 }, (_, at) => ({
    key: `job-${at + 1}`, url: `https://ci.example/jobs/${at + 1}`, cells: { name: NAMES[at % NAMES.length]!, minutes: at % 9 } })) },
  log: { kind: null, type: 'combine/log@1', records: Array.from({ length: 200 }, (_, at) => ({
    at: new Date(Date.UTC(2026, 11, 20, 9, 0, at)).toISOString(), level: at % 17 === 0 ? 'warn' : 'info', source: 'worker-2',
    text: `Imported file ${at + 1} of 200`, ext: { acme: { pid: 4100 + at, duration_ms: at * 3 } } })) },
};
const { kind, type, records } = (SCENES[query.get('view') as keyof typeof SCENES] ?? SCENES.table) as { kind: { record: string } | null; type?: string; records: JsonObject[] };
const recordType = kind?.record ?? type!;

if (query.has('light')) {
  const light = { '--ink': '#ffffff', '--surface': '#f6f6fa', '--raised': '#e9e9f1', '--text': '#1b1c24', '--text-muted': '#565869',
    '--control-border': '#8a8c9c', '--lavender': '#5148c7', '--selection': '#5148c733', '--danger': '#b3261e' };
  for (const [name, value] of Object.entries(light)) document.documentElement.style.setProperty(name, value);
}

const HASH = 'ab'.repeat(32);
const port = new MemoryPanelPort();
const entry: PanelEntry = { kind: 'listed', summary: {
  id: 'p', title: 'Issues', renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
  plugin: { reference: 'acme@1/items', kind: kind === null ? null : { id: 'acme/items', hash: HASH }, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'm',
    announcement: { resultId: '1' as DecimalU64, generation: '1' as DecimalU64, descriptorHash: 'h', recordType, bytes: 9,
      records: records.length, errors: 0, recordsCapped: false, asOfMs: Date.now(), finishedMs: Date.now(), mark: 'current' } },
} };
const pause = (ms: number) => new Promise((done) => { setTimeout(done, ms); });

const log: string[] = [];
Object.assign(window, { log, port });
for (const type of ['click', 'keydown', 'contextmenu']) {
  document.addEventListener(type, (event) => log.push(`${type}${event.defaultPrevented ? '!' : ''}`));
}
if (query.get('view') === 'popup') {
  createRoot(document.getElementById('root')!).render(<Popup />);
  await pause(900);
  document.body.dataset.ready = 'true';
  await new Promise(() => {});
}
createRoot(document.getElementById('root')!).render(
  <div style={{ height: '100vh', display: 'flex', flexDirection: 'column', background: 'var(--surface)' }}>
    <textarea aria-label="Elsewhere" style={{ height: 24 }} />
    <div className="tile-body">
      <DataPanel hostId={'h' as HostId} space="/work" panelId="p" focused session={1} connected port={port} entry={entry}
        openUrlPort={{ openUrl: async (url) => { log.push(`open ${url}`); } }} />
    </div>
  </div>,
);
await pause(200);
port.resultSends[0]!.resolve({
  space: '/work', panel: 'p', resultId: '1' as DecimalU64, descriptorHash: 'h', kindHash: kind === null ? null : HASH,
  descriptor: parseDescriptor({ record_type: recordType, ...(type === 'combine/row@1' ? { columns: [
    { id: 'name', label: 'Job', type: 'text' }, { id: 'minutes', label: 'Minutes', type: 'number' }] } : {}) })!,
  result: parseResult({ records, page: { next_cursor: null, truncated: false } })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
});
await pause(200);
if (kind !== null) port.kindSends[0]!.resolve(kind as unknown as JsonObject);
await pause(500);
if (query.has('open')) {
  document.querySelector<HTMLElement>(`[data-view-at="/${query.get('open') || 1}"]`)?.focus();
  showActiveRecord(document.querySelector('.data-panel'));
}
if (query.has('menu')) {
  document.querySelector('[data-view-at="/2"]')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: 210, clientY: 190 }));
}
await pause(300);
document.body.dataset.ready = 'true';
