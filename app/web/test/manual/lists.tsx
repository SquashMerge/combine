/**
 * Draws lists of the real View in a real layout engine, with rows of varying height, and checks that
 * the row at the top stays where it is while the panel's width changes, which jsdom can't show.
 */
import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import '../../src/panels/dataPanel.css';
import { PanelSites } from '../../src/panels/panelViewMemory';
import type { HostId } from '../../src/model/ids';
import { View } from '../../src/renderers/view/View';
import { defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64 } from '../../src/model/ids';
import type { PanelSummary } from '../../src/model/panels';
import { parseDescriptor, parseResult, type JsonObject } from '../../src/model/records';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host as hostView, snapshot, space } from '../support/snapshots';

interface Check {
  name: string;
  pass: boolean;
  measured: unknown;
}

const LIST = { node: 'list', item: { node: 'stack', children: [
  { node: 'text', value: '/title' }, { node: 'text', value: '/body' },
] } };
const SECTIONED = { node: 'section', title: 'Rows', collapsible: false, children: [LIST] };
const RECORDS = Array.from({ length: 120 }, (_, at) => ({
  id: `row-${at}`, title: `Row ${at}`, body: 'round the figure '.repeat(1 + (at * 7) % 23),
}));

const frame = () => new Promise<void>((done) => { requestAnimationFrame(() => setTimeout(done, 20)); });
const settle = async () => { for (let at = 0; at < 8; at += 1) await frame(); };
const host = document.getElementById('root')!;
const root = createRoot(host);
let drawn = 0;

interface Stage { box: HTMLElement; list: HTMLElement; site: PanelSites }

async function show(view: unknown, width: number, kept: boolean, records: readonly unknown[] = RECORDS): Promise<Stage> {
  drawn += 1;
  const site = new PanelSites('host' as HostId, '/work', `panel-${drawn}`, () => undefined, null);
  const sites = { site: (path: string) => site.site('kind', path), pending: () => site.pending, keyAt: (at: string) => RECORDS[Number(at.slice(1))]!.id };
  flushSync(() => root.render(
    <div key={drawn} style={{ width, height: 384, display: 'flex', flexDirection: 'column' }}>
      <section className="data-panel" data-fill="true">
        <div className="data-panel-content" data-fill="true">
          <View view={view} records={records} nowMs={0} zone={0} {...(kept ? { sites } : {})} />
        </div>
      </section>
    </div>,
  ));
  await settle();
  const box = host.firstElementChild as HTMLElement;
  return { box, list: box.querySelector<HTMLElement>('.combine-view__list-scroll')!, site };
}

const rowsOf = (list: HTMLElement) => [...list.querySelectorAll<HTMLElement>(':scope > ul > li')]
  .sort((a, b) => Number(a.dataset.viewIndex) - Number(b.dataset.viewIndex));
/** The row at the top, and how far it starts from there. */
function atTop(list: HTMLElement) {
  const { top } = list.getBoundingClientRect();
  const row = rowsOf(list).find((each) => each.getBoundingClientRect().bottom > top + 0.5)!;
  const box = row.getBoundingClientRect();
  return { index: Number(row.dataset.viewIndex), offset: box.top - top };
}
/** How far the row is from where it was; one too short now to reach the panel keeps its last 28px there. */
function movedBy(list: HTMLElement, { index, offset }: ReturnType<typeof atTop>) {
  const row = rowsOf(list).find((each) => Number(each.dataset.viewIndex) === index)?.getBoundingClientRect();
  return row === undefined ? null
    : Math.round((row.top - list.getBoundingClientRect().top - (offset + row.height > 0 ? offset : 28 - row.height)) * 10) / 10;
}
/** Scrolls as a reader does, a part of the panel at a time. */
async function scrollDown(list: HTMLElement, steps: number, by = 220) {
  for (let step = 0; step < steps; step += 1) { list.scrollTop += by; await frame(); }
  await settle();
}

const PLACES = [3, 14, 45];

/** Each of `widths` in turn, at each place in the list. */
async function widths(name: string, view: unknown, kept: boolean, steps: readonly number[], jump: boolean): Promise<Check> {
  const seen = [];
  for (const place of PLACES) {
    const { box, list } = await show(view, steps[0]!, kept);
    if (jump) { list.scrollTop = place * 220; await settle(); } else await scrollDown(list, place);
    const start = atTop(list);
    if (start.index === 0) throw new Error('the list did not scroll: is the stylesheet there?');
    const moved: (number | null)[] = [];
    for (const width of steps.slice(1)) {
      box.style.width = `${width}px`;
      // Every frame: a row that jumps away and back is seen.
      for (let at = 0; at < 6; at += 1) {
        await frame();
        moved.push(movedBy(list, start));
      }
    }
    const end = list.scrollTop >= list.scrollHeight - list.clientHeight - 1;
    seen.push({ place, start, moved: [...new Set(moved)], end });
  }
  return {
    name: `${name}: ${steps.join(' → ')}${kept ? ', kept' : ''}${jump ? ', after a jump' : ''}`,
    pass: seen.every(({ moved, end }) => end || moved.every((by) => by !== null && Math.abs(by) < 1.1)),
    measured: seen,
  };
}

/** Narrowed while hidden, as a layout tab that isn't shown may be, and shown again. */
async function hidden(how: 'display' | 'height'): Promise<Check> {
  const seen = [];
  for (const place of PLACES) {
    const { box, list } = await show(LIST, 420, true);
    await scrollDown(list, place);
    const start = atTop(list);
    if (how === 'display') box.style.display = 'none';
    else box.style.height = '0';
    await settle();
    box.style.width = '300px';
    await settle();
    box.style.display = 'flex';
    box.style.height = '384px';
    await settle();
    seen.push({ place, start, now: atTop(list), moved: movedBy(list, start) });
  }
  return {
    name: `a list hidden by ${how}, narrowed and shown again is at the same row`,
    pass: seen.every(({ moved }) => moved !== null && Math.abs(moved) < 1.1),
    measured: seen,
  };
}

const u64 = (value: number) => String(value) as DecimalU64;
const HASH = 'ab'.repeat(32);
let spaces = 0;

/** The app with one list panel beside an empty tile, and a way to push another ratio, as another window does. */
async function app(ratio: number) {
  spaces += 1;
  const path = `/src/space-${spaces}`;
  const panels = new MemoryPanelPort();
  const layouts = new MemoryLayoutPort();
  const native = u64(7);
  let request = u64(0);
  layouts.onWatch = (_host, _space, id) => { request = id; };
  drawn += 1;
  flushSync(() => root.render(
    <div key={drawn} style={{ width: 1_100, height: 560 }}>
      <App port={new MemoryHostsPort(snapshot([hostView('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, path)])]))}
        clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, {
          ...defaultClientState(), lastSpace: { spaceId: path, selectedAtMs: u64(1) }, spaces: { [path]: emptySpaceState(path) },
        }]]))}
        layoutPort={layouts} panelPort={panels} terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory} />
    </div>,
  ));
  await settle();
  let revision = 0;
  const push = (next: number) => {
    revision += 1;
    layouts.push(HOST_A, {
      space: path, layoutRevision: u64(revision), readOnly: false, error: null, dropped: null,
      tabs: oneTab({ type: 'split', dir: 'h', ratio: next,
        a: { type: 'tile', id: 'left', panels: ['a'], active: 'a' }, b: { type: 'tile', id: 'right', panels: [], active: null } }),
    });
  };
  push(ratio);
  const panel: PanelSummary = {
    id: 'a', title: 'a', renderer: 'records', revision: u64(1), state: 'validated', error: null, lifetime: 'persistent', createdBy: null,
    plugin: {
      reference: 'a@1/list', kind: { id: 'a/list', hash: HASH }, manifestHash: 'manifest', refresh: { policy: 'manual', intervalSecs: null },
      announcement: {
        resultId: u64(1), generation: u64(1), targetGeneration: u64(1), descriptorHash: 'descriptor', recordType: 'plugin/items@1',
        bytes: 10, records: RECORDS.length, errors: 0, recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
      },
    },
  };
  panels.emit({
    kind: 'list', hostId: HOST_A, nativeSession: native, request,
    list: { space: path, panels: [panel], closedPanels: [], skipped: [], error: null },
  });
  await settle();
  panels.resultSends[0]!.resolve({
    space: path, panel: 'a', resultId: u64(1), descriptorHash: 'descriptor', kindHash: HASH,
    descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
    result: parseResult({ records: RECORDS as unknown as JsonObject[], page: { next_cursor: null, truncated: false } })!,
    appended: u64(0), linesDropped: u64(0),
  });
  await settle();
  panels.kindSends[0]!.resolve({
    record: { type: 'object', properties: { id: { type: 'string' }, title: { type: 'string' }, body: { type: 'string' } } },
    paging: { mode: 'append', key: '/id' }, view: LIST,
  });
  await settle();
  const list = host.querySelector<HTMLElement>('.combine-view__list-scroll');
  if (list === null) throw new Error(`no list: ${host.textContent}`);
  return { list, push };
}

/** The ratio of a split changed in one step from outside, which draws the list again in the same commit. */
async function pushed(): Promise<Check> {
  const seen = [];
  for (const [from, to] of [[0.6, 0.3], [0.3, 0.6], [0.7, 0.45]] as const) {
    for (const steps of [6, 14, 20, 30, 40]) {
      const { list, push } = await app(from);
      await scrollDown(list, steps);
      const start = atTop(list);
      const width = list.clientWidth;
      push(to);
      await settle();
      seen.push({ from, to, steps, widths: [width, list.clientWidth], start, moved: movedBy(list, start),
        end: list.scrollTop >= list.scrollHeight - list.clientHeight - 1 });
    }
  }
  return {
    name: 'a split ratio pushed from outside leaves the row at the top',
    pass: seen.every(({ widths: [was, is], start, moved, end }) => was !== is && start.index > 0 && (end || (moved !== null && Math.abs(moved) < 1.1))),
    measured: seen,
  };
}

/** A table's rows are one line each at any width. */
async function table(): Promise<Check> {
  const { box } = await show({ node: 'table', columns: [
    { label: 'Title', cell: { node: 'text', value: '/title' } }, { label: 'Body', cell: { node: 'text', value: '/body' } },
  ] }, 420, true);
  // The table's code is loaded when one is first drawn.
  for (let wait = 0; wait < 20 && box.querySelector('.records-scroller') === null; wait += 1) await settle();
  await settle();
  const list = box.querySelector<HTMLElement>('.records-scroller');
  if (list === null) throw new Error(`no table: ${box.textContent}`);
  const seen = [];
  for (const top of [530, 1_900, 100_000]) {
    list.scrollTop = top;
    await settle();
    const start = list.scrollTop;
    for (const width of [300, 900, 240, 420]) {
      box.style.width = `${width}px`;
      await settle();
      const heights = [...list.querySelectorAll<HTMLElement>('.records-body > *')].map((row) => row.offsetHeight);
      seen.push({ width, start, now: list.scrollTop, heights: [...new Set(heights)] });
    }
  }
  return {
    name: 'a View table keeps its scroll at every width, its rows one height',
    pass: seen.every(({ start, now, heights }) => start === now && heights.length === 1),
    measured: seen,
  };
}

const FILES = Array.from({ length: 40 }, (_, file) => {
  const lines = Array.from({ length: 4 + (file * 5) % 17 }, (_, line) => ` ${'round the figure '.repeat(1 + ((file + line) * 7) % 13)}`);
  return {
    path: `src/part-${file % 6}/file-${file}.ts`, status: 'Modified', additions: 0, deletions: 0,
    patch: [`@@ -1,${lines.length} +1,${lines.length} @@`, ...lines, ''].join('\n'),
  };
});
const DIFFS = { node: 'list', item: {
  node: 'diff', patch: '/patch', path: '/path', status: '/status', additions: '/additions', deletions: '/deletions',
} };

/** A line of many short diffs, across widths, the tree and wrap. */
async function diffs(kept: boolean, place: number, number: number): Promise<Check> {
  const { box, list } = await show(DIFFS, 1_000, kept, FILES);
  const press = async (label: string) => {
    const button = [...box.querySelectorAll('button')]
      .find((each) => `${each.getAttribute('aria-label')} ${each.textContent}`.toLowerCase().includes(label));
    if (button === undefined) throw new Error(`no ${label} button`);
    button.click();
    await settle();
  };
  await press('wrap');
  for (let pass = 0; pass < 3; pass += 1) { list.scrollTop = place; await settle(); }
  const { top } = list.getBoundingClientRect();
  const lines = [...list.querySelectorAll<HTMLElement>('.combine-view__diff-row[data-new-line]')]
    .filter((each) => each.getBoundingClientRect().top >= top + 28);
  const row = lines.find((each) => Number(each.dataset.newLine) === number) ?? lines[0]!;
  const file = row.closest('li')!.dataset.viewIndex;
  const line = row.dataset.newLine;
  // The line at the top of what is in sight.
  list.scrollTop += row.getBoundingClientRect().top - top - 28;
  await settle();
  const down = () => {
    const now = list.querySelector(`li[data-view-index="${file}"] .combine-view__diff-row[data-new-line="${line}"]`);
    return now === null ? null : Math.round((now.getBoundingClientRect().top - top) * 10) / 10;
  };
  const start = down();
  const seen: unknown[] = [];
  let pass = start !== null;
  const look = (step: string) => {
    const now = down();
    seen.push({ step, now });
    pass &&= now !== null && Math.abs(now - start!) < 1.5;
  };
  for (const width of [560, 1_100, 360, 1_000]) {
    box.style.width = `${width}px`;
    await settle();
    look(`${width}px`);
  }
  for (const step of ['changed files', 'changed files', 'wrap', 'wrap']) { await press(step); look(step); }
  return { name: `a line of a short diff stays across widths, tree and wrap, from ${place}${kept ? ', kept' : ''}`,
    pass, measured: { file, line, start, seen } };
}

async function run() {
  const checks: Check[] = [];
  const all: (() => Promise<Check>)[] = [pushed, table];
  for (const kept of [true, false]) {
    for (const [place, line] of [[2_000, 12], [6_000, 3], [9_000, 6]] as const) all.push(() => diffs(kept, place, line));
  }
  for (const kept of [true, false]) {
    for (const jump of [false, true]) {
      for (const steps of [[420, 300], [300, 420], [420, 380, 340, 300, 340, 420], [900, 240, 900]]) {
        all.push(() => widths('a list', LIST, kept, steps, jump));
      }
    }
    all.push(() => widths('a list in a section', SECTIONED, kept, [420, 300], false));
  }
  all.push(() => hidden('display'), () => hidden('height'));
  for (const [at, check] of all.entries()) {
    document.getElementById('result')!.textContent = `running ${at + 1} of ${all.length}`;
    try {
      checks.push(await check());
    } catch (error) {
      checks.push({ name: 'a check threw', pass: false, measured: String(error) });
    }
  }
  const failed = checks.filter((each) => !each.pass);
  document.getElementById('result')!.textContent = JSON.stringify({ pass: failed.length === 0, checks }, null, 2);
}

void run();
