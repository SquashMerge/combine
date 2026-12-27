/**
 * The two popups that can be moved and resized, in a real layout engine, over a stand-in for the window:
 * `popups.html?show=diff` is a pull request's popup on its diff (`checks` on its checks, `detail` on its text)
 * and `?show=records` a records popup with a long table, or by `&view=`: `short`, `log`, `chart` or `fields`.
 * `&unsent` puts two files whose changes GitHub didn't send first in the diff.
 * `&thread` gives it requests and `&ask` opens its request box. `&box=20,30,900,600` starts from a kept place, where `-` leaves the popup
 * its own width or height, and `&light` is the light theme. What is kept is in `window.kept`, and `window.cut()`
 * names the parts under a records popup's panel that aren't wholly in sight. The records and people are made up.
 */
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import checksKind from '../../../../crates/combined/src/core/kinds/checks.json';
import diffKind from '../../../../crates/combined/src/core/kinds/diff.json';
import detailKind from '../../../../crates/combined/src/core/kinds/pr-detail.json';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import type { DetailView } from '../../src/model/panels';
import { type PopupBox, parsePopupBox } from '../../src/model/popupBox';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { DetailModal } from '../../src/shell/DetailModal';
import { RecordsModal } from '../../src/shell/RecordsModal';
import { DetailCommentStore } from '../../src/shell/useDetailComments';
import { ThreadStore } from '../../src/shell/usePanelThreads';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryPromptPort } from '../support/memoryPromptPort';

const query = new URLSearchParams(location.search);
applyLookToRoot(document.documentElement, resolveLook({
  settings: { version: 1, theme: query.has('light') ? 'paper' : SETTINGS_DEFAULTS.theme }, herdr: null, systemDark: true, isFontAvailable: () => true,
}));

const n = (value: number) => String(value) as DecimalU64;
const HOST = 'h' as HostId;
const session = { connectionNumber: n(1), instance: 'c' };
const space = () => ({ terminals: [], agents: [], session, instance: 'c', lastAgent: null });

const patch = (file: number) => {
  const body = Array.from({ length: 60 }, (_, at) => (at % 9 === 4
    ? [`-  const total = add(items_${file}, ${at});`, `+  const total = add(items_${file}, ${at}, { round: "half-even", currency: order.currency });`]
    : [`   rows.push(line(${at}));`])).flat();
  return ['index a1a1a1a..b1b1b1b 100644', '@@ -1,60 +1,60 @@ export function invoice(order: Order) {', ...body, ''].join('\n');
};
const DIFFS = Array.from({ length: 6 }, (_, at) => ({ path: `src/invoice/part-${at + 1}.ts`, patch: patch(at + 1), status: 'Modified', binary: false, additions: 7, deletions: 7, truncated: false }));
const UNSENT = [['assets/logo.png', 0, 0], ['package-lock.json', 9412, 8033]].map(([path, additions, deletions]) => ({ path, patch: '', status: 'Modified',
  binary: false, additions, deletions, truncated: true, url: 'https://github.com/acme/widgets/pull/12/files#diff-1' }));
const REF = { backend: 'github', site: 'github.com', scope: 'acme/widgets', id: '12' };
const PULL = { pull_request: { ref: REF, title: 'Round invoice totals half to even', state: 'Open', author: 'ada', assignees: [], labels: ['billing'], head: 'round-totals', base: 'main',
  updated_at: '2026-12-20T09:30:00Z', url: 'https://github.com/acme/widgets/pull/12' }, body_markdown: '## Why\n\nTotals drifted by a cent on long invoices.', comments: [], comments_total: 0 };

const CHECKS = Array.from({ length: 40 }, (_, at) => ({ ref: { ...REF, id: `check-${at + 1}` }, name: `build / part ${at + 1}`, state: at % 9 === 4 ? 'Failed' : 'Passed', native_state: 'completed',
  url: `https://github.com/acme/widgets/runs/${at + 1}`, subject: { type: 'pull_request', ref: REF }, finished_at: '2026-12-20T09:30:00Z' }));

/** The three Views of a pull request, each with its kind and records. */
const SHOWN = [
  { name: 'pr-detail', hash: 'ab'.repeat(32), kind: detailKind, records: [PULL] as unknown[] },
  { name: 'checks', hash: 'ef'.repeat(32), kind: checksKind, records: CHECKS },
  { name: 'diff', hash: 'cd'.repeat(32), kind: diffKind, records: query.has('unsent') ? [...UNSENT, ...DIFFS] : DIFFS },
];

class PullPort extends MemoryPanelPort {
  override async fetchResult(_host: HostId, path: string, panel: string, resultId: DecimalU64) {
    const { hash, kind, records } = SHOWN[Number(panel.at(-1))]!;
    return { space: path, panel, resultId, descriptorHash: 'h', kindHash: hash, descriptor: parseDescriptor({ record_type: kind.record })!,
      result: parseResult({ records } as unknown as JsonObject)!, appended: n(0), linesDropped: n(0) };
  }
  override async fetchKind(_host: HostId, hash: string) { return SHOWN.find((view) => view.hash === hash)!.kind as unknown as JsonObject; }
}

const VIEWS = SHOWN.map(({ name, hash, kind, records: { length } }, at): DetailView => ({
  panel: `@detail/2/${at}`, title: PULL.pull_request.title, error: null, state: 'validated',
  plugin: { reference: `github@2/${name}`, kind: { id: `combine/${name}`, hash }, manifestHash: 'm', refresh: { policy: 'manual', intervalSecs: null },
    announcement: { resultId: n(at + 1), generation: n(1), targetGeneration: n(1), descriptorHash: 'h', recordType: kind.record, bytes: 9, records: length,
      errors: 0, recordsCapped: false, asOfMs: Date.now(), finishedMs: Date.now(), mark: 'current', subject: { id: 'pr/12', label: 'acme/widgets#12' } } },
}));

const parts = query.get('box')?.split(',').map((part) => (part === '-' ? null : Number(part)));
const first = parts === undefined ? null : parsePopupBox({ left: parts[0], top: parts[1], width: parts[2], height: parts[3] });
const events: string[] = [];
Object.assign(window, { kept: first, events });

function usePlacement() {
  const [box, setBox] = useState<PopupBox | null>(first);
  return { box, onBox: (next: PopupBox | null) => { Object.assign(window, { kept: next }); setBox(next); } };
}

function Detail() {
  const placement = usePlacement();
  const [open, setOpen] = useState(true);
  const [port] = useState(() => new PullPort());
  const [store] = useState(() => new DetailCommentStore(new MemoryPromptPort()));
  return open ? <DetailModal scope={{ hostId: HOST, space: '/work', nativeSession: n(1) }} views={VIEWS} port={port} placement={placement}
    claim={() => true} onClose={() => { events.push('close'); setOpen(false); }} comments={{ store, space }} /> : null;
}

const row = (at: number) => ({ key: `row-${at}`, cells: { name: `Import of the ${at + 1}. ledger`, owner: ['ada', 'grace'][at % 2], minutes: at % 9, note: 'Finished without a warning' } });
const COLUMNS = ['name', 'owner', 'minutes', 'note'].map((id) => ({ id, label: id[0]!.toUpperCase() + id.slice(1), type: id === 'minutes' ? 'number' : 'text' }));
const table = (rows: number) => ({ descriptor: { record_type: 'combine/row@1', columns: COLUMNS }, records: Array.from({ length: rows }, (_, at) => row(at)) as unknown[] });
const SCENES: Record<string, ReturnType<typeof table> | { descriptor: object; records: unknown[] }> = {
  table: table(80),
  short: table(3),
  log: { descriptor: { record_type: 'combine/log@1' }, records: Array.from({ length: 200 }, (_, at) => ({
    at: `10:${String(Math.floor(at / 60)).padStart(2, '0')}:${String(at % 60).padStart(2, '0')}`, level: at % 17 === 0 ? 'warn' : 'info', text: `Imported file ${at + 1} of 200` })) },
  chart: { descriptor: { record_type: 'combine/series@1', x_axis: 'category' }, records: ['Mon', 'Tue', 'Wed', 'Thu'].flatMap((x, at) => [{ series: 'imported', x, y: 20 + at * 7 }, { series: 'skipped', x, y: 9 - at }]) },
  fields: { descriptor: { record_type: 'combine/object@1' }, records: Array.from({ length: 12 }, (_, at) => ({ title: `Ledger ${at + 1}`,
    fields: [{ label: 'State', value: 'Imported' }, { label: 'Owner', value: 'ada' }, { label: 'Rows', value: 40 + at }] })) },
};
const scene = SCENES[query.get('view') ?? 'table']!;

/**
 * What isn't wholly in sight of a records popup's buttons, its thread's line and list, and its request box.
 * The rest of the thread may be scrolled away where the room is short, and in a very low window its line too.
 */
function cut(): string[] {
  const popup = document.querySelector('.records-modal')!.getBoundingClientRect();
  const thread = document.querySelector('.request-thread')!.getBoundingClientRect();
  const parts = document.querySelectorAll('.request-line, .request-line button, .request-list, .request-box > .request-buttons, .request-box > .request-buttons button, .records-modal-footer, .records-modal-footer button');
  return [...parts].filter((part) => {
    const box = part.getBoundingClientRect();
    if (box.height === 0) return false;
    const frame = part.closest('.request-thread') === null ? popup : thread;
    const top = Math.max(frame.top, popup.top, 0), bottom = Math.min(frame.bottom, popup.bottom, innerHeight);
    return box.top < top - 0.5 || box.bottom > bottom + 0.5 || box.left < popup.left || box.right > popup.right;
  }).map((part) => `${part.className || part.tagName}: ${part.textContent!.slice(0, 30)}`);
}
Object.assign(window, { cut });

function Records() {
  const placement = usePlacement();
  const [port] = useState(() => {
    const memory = new MemoryPanelPort();
    Object.assign(window, { port: memory });
    return memory;
  });
  const [store] = useState(() => {
    const threads = new ThreadStore(port);
    if (query.has('thread')) threads.receive({ kind: 'thread', hostId: HOST, nativeSession: n(1), space: '/work', panel: 'rec', thread: { agent: null, hold: null, otherApp: null, drafts: [],
      requests: Array.from({ length: 12 }, (_, at) => ({ id: n(at + 1), origin: 'user' as const, reached: false, phase: 'open' as const, progress: null, createdMs: Date.now(), updatedMs: Date.now(), anchor: null,
        messages: [{ from: 'user' as const, text: `Which ledgers failed on day ${at + 1}?`, atMs: Date.now(), queuedMs: Date.now(), delivery: 'queued' as const }] })) } });
    return threads;
  });
  return <RecordsModal hostId={HOST} space="/work" waiting={2} session={1} connected port={port} placement={placement} threads={{ store, space }}
    panel={{ id: 'rec', title: 'Ledger imports', renderer: 'records', revision: n(3), state: 'validated', error: null, createdBy: { type: 'agent', slot: null }, lifetime: 'scratch', plugin: null }}
    busy={false} pinBlocked={null} onClose={() => events.push('close')} onPin={() => events.push('pin')} />;
}

const pause = (ms: number) => new Promise((done) => { setTimeout(done, ms); });
const records = query.get('show') === 'records';
createRoot(document.getElementById('root')!).render(<div style={{ height: '100vh', background: 'var(--ink)' }}>
  <textarea aria-label="Terminal" autoFocus defaultValue="$ " style={{ margin: 12 }} />
  {records ? <Records /> : <Detail />}
</div>);
await pause(400);
if (records) {
  const { port } = window as unknown as { port: MemoryPanelPort };
  port.sends[0]!.resolve({ space: '/work', id: 'rec', revision: n(3), renderer: 'records', source: '', state: 'validated', error: null,
    descriptor: parseDescriptor(scene.descriptor as JsonObject), result: parseResult({ records: scene.records } as unknown as JsonObject) });
  await pause(300);
  if (query.has('ask')) [...document.querySelectorAll<HTMLElement>('.request-thread button')].find((button) => /^Ask/.test(button.textContent ?? ''))?.click();
} else document.querySelectorAll<HTMLElement>('.detail-modal [role="tab"]')[['detail', 'checks', 'diff'].indexOf(query.get('show') ?? '')]?.click();
await pause(600);
document.body.dataset.ready = 'true';
