/**
 * Values that are marked when they change, with made-up data, in a real layout engine: a table that a
 * stream updates and a View that newer results replace. A state changes every few seconds. The panels' clock
 * runs ahead by 40 s before each change, so that a value has stood long enough. The same panels are drawn
 * in the dark and the light theme. `?still` changes nothing by itself: `window.change()` does.
 */
import { type ComponentProps, type CSSProperties, useSyncExternalStore } from 'react';
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { lookVariables, resolveLook } from '../../src/model/look';
import type { PanelEntry, PanelResultContent } from '../../src/model/panels';
import { type JsonObject, parseDescriptor } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const query = new URLSearchParams(location.search);
const HOST = 'h' as HostId;
const EVERY_MS = 4_000;
const n = (value: number) => String(value) as DecimalU64;
const animate = { change: 'highlight' };

let ahead = 0;
const now = () => Date.now() + ahead;
let step = 0;
const listeners = new Set<() => void>();

const JOBS = ['build', 'lint', 'unit tests', 'page tests', 'package', 'docs', 'deploy', 'smoke test'];
const STATES = ['passed', 'running', 'failed', 'passed'];
/** One job changes at each step, and the last one's time does every time. */
const jobs = (at: number): JsonObject[] => JOBS.map((name, i) => {
  const turns = Math.floor((at + JOBS.length - 1 - i) / JOBS.length);
  return {
    key: name,
    cells: { name, state: STATES[turns % STATES.length]!, runner: `runner ${1 + ((i + turns) % 3)}`, seconds: 20 + i * 7 + at },
  };
});
const service = (at: number): JsonObject => ({
  key: 'web', name: 'web', state: ['healthy', 'degraded'][at % 2]!, version: `1.${4 + Math.floor(at / 2)}`,
  tags: at % 3 === 0 ? ['eu', 'us'] : ['eu', 'us', 'asia'], since: new Date(Date.UTC(2026, 11, 1, 8 + (at % 6))).toISOString(),
  requests: 1200 + at * 13,
});

interface Tile {
  id: string;
  title: string;
  width: number;
  height: number;
  descriptor: JsonObject;
  view?: JsonObject;
  records(at: number): JsonObject[];
}

const column = (id: string, label: string, type = 'text', highlight = false) => ({ id, label, type, ...(highlight ? { highlight } : {}) });
const TILES: Tile[] = [
  {
    id: 'table', title: 'Jobs', width: 540, height: 300, records: jobs,
    descriptor: { record_type: 'combine/row@1', columns: [
      column('name', 'Job'), column('state', 'State', 'state', true), column('runner', 'Runner', 'text', true), column('seconds', 'Seconds', 'number'),
    ] },
  },
  {
    id: 'view', title: 'Service', width: 270, height: 300, records: (at) => [service(at)],
    descriptor: { record_type: 'combine/row@1', columns: [column('name', 'Name')] },
    view: { node: 'fields', fields: [
      { label: 'Name', value: { node: 'text', value: '/name' } },
      { label: 'State', value: { node: 'badge', value: '/state', animate } },
      { label: 'Version', value: { node: 'text', value: '/version', animate } },
      { label: 'Regions', value: { node: 'chips', value: '/tags', animate } },
      { label: 'Since', value: { node: 'time', value: '/since', format: 'datetime', animate } },
      { label: 'Requests', value: { node: 'text', value: '/requests' } },
    ] },
  },
  {
    id: 'list', title: 'Jobs, as a list', width: 270, height: 300, records: jobs,
    descriptor: { record_type: 'combine/row@1', columns: [column('name', 'Job')] },
    view: { node: 'list', item: { node: 'row', children: [
      { node: 'text', value: '/cells/name' }, { node: 'badge', value: '/cells/state', animate },
    ] } },
  },
];

/** The one with a chosen row, which is the first of the two that change each time. */
TILES.push({
  id: 'chosen', title: 'Chosen row', width: 540, height: 190,
  records: (at) => ['web', 'api', 'mail', 'search'].map((name, i) => ({
    key: name, name, state: STATES[(at + i) % 2]!, version: `1.${i % 2 === 0 ? 4 + at : 4}`,
  })),
  descriptor: { record_type: 'combine/row@1', columns: [column('name', 'Name')] },
  view: { node: 'table', columns: [
    { label: 'Service', cell: { node: 'text', value: '/name' } },
    { label: 'Version', cell: { node: 'text', value: '/version', animate } },
    { label: 'State', cell: { node: 'badge', value: '/state', animate } },
  ] },
});

const HASH = 'c1'.repeat(32);

class DemoPort extends MemoryPanelPort {
  constructor(private readonly tile: Tile) {
    super();
  }
  override async fetchResult(_host: HostId, space: string, panel: string, resultId: DecimalU64): Promise<PanelResultContent> {
    return {
      space, panel, resultId, descriptorHash: 'h', kindHash: this.tile.view === undefined ? null : HASH,
      descriptor: parseDescriptor(this.tile.descriptor)!, result: { records: this.tile.records(step), errors: [], asOf: null },
      appended: n(0), linesDropped: n(0),
      ...(this.tile.view === undefined ? { stream: { live: true, pointsSkipped: n(0), updatedMs: now() } } : {}),
    };
  }
  override async fetchKind(): Promise<JsonObject> {
    return { view: this.tile.view!, ...(this.tile.id === 'chosen' ? { selection: { sets: 'service', value: '/name' } } : {}) };
  }
}
const THEMES = [['Dark', 'graphite'], ['Light', 'paper']].map(([label, theme]) => ({
  label: label!,
  ports: TILES.map((tile) => new DemoPort(tile)),
  // As the app sets them on the page, but on a part of it. The two that shell.css works out are said again.
  style: {
    ...lookVariables(resolveLook({ settings: { version: 1, theme: theme! }, herdr: null, systemDark: theme !== 'paper', isFontAvailable: () => false })),
    '--line': 'color-mix(in srgb, var(--control-border) 35%, transparent)',
    colorScheme: theme === 'paper' ? 'light' : 'dark',
    color: 'var(--text)', background: 'var(--surface)', padding: 16, borderRadius: 8,
  } as CSSProperties,
}));

function change(): void {
  ahead += 40_000;
  step += 1;
  TILES.forEach((tile, i) => {
    if (tile.view !== undefined) return;
    THEMES.forEach(({ ports }) => ports[i]!.emit({
      kind: 'replace', hostId: HOST, nativeSession: n(1), space: '/work', panel: tile.id, resultId: n(1), seq: n(step),
      records: tile.records(step), updatedMs: now(),
    }));
  });
  listeners.forEach((tell) => tell());
}
Object.assign(window, { change });
if (!query.has('still')) setInterval(change, EVERY_MS);

const entry = (tile: Tile, at: number): PanelEntry => {
  const resultId = n(tile.view === undefined ? 1 : at + 1);
  return {
    kind: 'listed',
    summary: {
      id: tile.id, title: tile.title, renderer: 'records', revision: n(1), state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
      plugin: {
        reference: 'demo@1/marks', kind: tile.view === undefined ? null : { id: 'demo/marks', hash: HASH },
        refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'm',
        announcement: {
          resultId, generation: n(1), descriptorHash: 'h', recordType: 'combine/row@1', bytes: 9, records: 1, errors: 0,
          recordsCapped: false, asOfMs: now(), finishedMs: now(), mark: 'current',
        },
      },
    },
  };
};

const CHOSEN: ComponentProps<typeof DataPanel>['viewSelection'] = {
  scope: { hostId: HOST, space: '/work', session: 1 }, held: new Map([['service', 'web']]), requestSelection: () => 'refused',
};

function Page() {
  const at = useSyncExternalStore((tell) => {
    listeners.add(tell);
    return () => listeners.delete(tell);
  }, () => step);
  return (
    <main style={{ display: 'grid', gap: 16 }}>
      {THEMES.map(({ label, ports, style }) => (
        <section key={label} data-theme={label} style={style}>
          <h3 style={{ margin: '0 0 12px', fontSize: 14 }}>{label}</h3>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 12, alignItems: 'flex-start' }}>
            {TILES.map((tile, i) => (
              <div key={tile.id} data-tile={tile.id} style={{ width: tile.width, height: tile.height, border: '1px solid var(--line)', borderRadius: 6, overflow: 'hidden', resize: 'both' }}>
                <DataPanel hostId={HOST} space="/work" panelId={tile.id} focused={false} entry={entry(tile, at)} session={1} connected port={ports[i]!} now={now} viewSelection={tile.id === 'chosen' ? CHOSEN : undefined} />
              </div>
            ))}
          </div>
        </section>
      ))}
    </main>
  );
}

createRoot(document.getElementById('root')!).render(<Page />);
