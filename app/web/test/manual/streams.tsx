/**
 * Charts and tables that a stream updates, with made-up data, in a real layout engine. Every tile is a
 * real data panel that a made-up daemon sends to, twice a second. `&light` is the light theme, `&still`
 * sends nothing, `?widths` is a table and a chart at six widths, and `?bench` draws 16 full panels for 30 s and leaves the time each drawing took, its
 * layout included, in `window.drawings`.
 */
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelEntry, PanelResultContent, PanelsEvent } from '../../src/model/panels';
import { type JsonObject, parseDescriptor } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { renderRecords } from '../../src/renderers/lazy';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const query = new URLSearchParams(location.search);
const HOST = 'h' as HostId;
const PERIOD_MS = 500;
const n = (value: number) => String(value) as DecimalU64;
const drawings: number[] = [];
Object.assign(window, { drawings });

interface Tile {
  id: string;
  title: string;
  width: number;
  height: number;
  descriptor: JsonObject;
  /** The records at a step; a time chart's are the new points alone. */
  at(step: number): JsonObject[];
  /** How many steps a time chart starts with and keeps; none for what is replaced. */
  steps?: number;
}

const wave = (step: number, seed: number) =>
  50 + 28 * Math.sin((step + seed * 17) / 11) + 12 * Math.sin((step * (seed + 2)) / 5) + 6 * Math.sin(step * 1.7 + seed);
const share = (value: number) => Math.round(Math.max(0, Math.min(100, value)) * 10) / 10;
const started = Date.now();
const time = (step: number, steps: number) => new Date(started + (step - steps) * PERIOD_MS).toISOString();
const NAMES = ['compiler', 'editor', 'browser', 'indexer', 'mail', 'music', 'backup', 'terminal'];

const cpu = (id: string, title: string, width: number, height: number, series: string[], steps = 120): Tile => ({
  id, title, width, height, steps,
  descriptor: { record_type: 'combine/series@1', x_axis: 'time', y_axis: { min: 0, max: 100 } },
  at: (step) => series.map((name, i) => ({ series: name, x: time(step, steps), y: share(wave(step, i) / (i + 1)), unit: '%' })),
});
const table = (id: string, width: number, height: number, rows: number): Tile => ({
  id, title: 'Programs', width, height,
  descriptor: {
    record_type: 'combine/row@1',
    columns: [
      { id: 'name', label: 'Program', type: 'text' }, { id: 'cpu', label: 'CPU %', type: 'number' },
      { id: 'mem', label: 'Memory MB', type: 'number' },
    ],
  },
  at: (step) => Array.from({ length: rows }, (_, i) => ({
    key: `p${i}`, cells: { name: `${NAMES[i % NAMES.length]} ${i}`, cpu: share(wave(step, i) / (1 + (i % 7))), mem: 80 + ((i * 97) % 900) },
  })).sort((a, b) => b.cells.cpu - a.cells.cpu),
});
const bars = (id: string, width: number, height: number): Tile => ({
  id, title: 'Memory by program', width, height, descriptor: { record_type: 'combine/series@1', x_axis: 'category' },
  at: (step) => NAMES.map((name, i) => ({ series: 'memory', x: name, y: Math.round(300 + 40 * wave(step, i)), unit: 'MB' })),
});

const TILES: Tile[] = query.has('bench')
  ? Array.from({ length: 16 }, (_, i) => (i % 4 === 3 ? table(`t${i}`, 380, 260, 200)
    : cpu(`c${i}`, `Load ${i}`, 380, 260, ['user', 'system', 'wait', 'idle', 'nice'], 200)))
  : query.has('widths') ? [160, 300, 380, 400, 450, 600].flatMap((width) => [
    table(`table${width}`, width, 200, 24), cpu(`chart${width}`, 'Load', width, 180, ['user']),
  ])
  : [
    cpu('wide', 'Load of the machine', 780, 260, ['user', 'system']),
    bars('bars', 380, 260),
    table('table', 380, 320, 24),
    cpu('small', 'Load', 250, 180, ['user', 'system']),
    cpu('low', 'Load', 380, 170, ['user']),
    cpu('tiny', 'Load', 160, 180, ['user']),
  ];

const entry = (tile: Tile): PanelEntry => ({
  kind: 'listed',
  summary: {
    id: tile.id, title: tile.title, renderer: 'records', revision: n(1), state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
    plugin: {
      reference: 'demo@1/live', kind: null, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'm',
      announcement: {
        resultId: n(1), generation: n(1), descriptorHash: 'h', recordType: String(tile.descriptor.record_type), bytes: 9, records: 1, errors: 0,
        recordsCapped: false, asOfMs: started, finishedMs: started, mark: 'current',
      },
    },
  },
});

/** Answers the one pull of a tile's base result, and then sends what its stream brings. */
class LivePort extends MemoryPanelPort {
  private step: number;
  private readonly kept: JsonObject[][];
  constructor(private readonly tile: Tile) {
    super();
    this.step = tile.steps ?? 1;
    this.kept = Array.from({ length: tile.steps ?? 0 }, (_, i) => tile.at(i));
  }
  private count(): number {
    return this.step * (this.kept[0]?.length ?? 1);
  }
  override async fetchResult(_host: HostId, space: string, panel: string, resultId: DecimalU64): Promise<PanelResultContent> {
    return {
      space, panel, resultId, descriptorHash: 'h', kindHash: null, descriptor: parseDescriptor(this.tile.descriptor)!,
      result: { records: this.tile.steps === undefined ? this.tile.at(this.step) : this.kept.flat(), errors: [], asOf: null },
      appended: n(this.count()), linesDropped: n(0), stream: { live: true, pointsSkipped: n(0), updatedMs: Date.now() },
    };
  }
  send(): void {
    const where = { hostId: HOST, nativeSession: n(1), space: '/work', panel: this.tile.id, resultId: n(1), updatedMs: Date.now() };
    const records = this.tile.at(this.step);
    const from = this.count();
    this.step += 1;
    let event: PanelsEvent;
    if (this.tile.steps === undefined) event = { ...where, kind: 'replace', seq: n(this.step), records };
    else {
      this.kept.push(records);
      this.kept.shift();
      event = { ...where, kind: 'append', fromSeq: n(from), records, linesDropped: n(0), kept: n(this.kept.flat().length) };
    }
    this.emit(event);
  }
  tell(live: boolean, linesDropped: number, pointsSkipped: number): void {
    this.emit({
      hostId: HOST, nativeSession: n(1), space: '/work', panel: this.tile.id, resultId: n(1), kind: 'stream_state', live,
      linesDropped: n(linesDropped), pointsSkipped: n(pointsSkipped),
    });
  }
}

const ports = TILES.map((tile) => new LivePort(tile));
const loop = { on: !query.has('still') };
Object.assign(window, { ports, loop });
// Half the panels at a time, as streams don't keep step.
let turn = 0;
setInterval(() => {
  turn += 1;
  if (loop.on) ports.forEach((port, i) => { if (i % 2 === turn % 2) port.send(); });
}, PERIOD_MS / 2);

/** Draws as the app does, and takes the time until the drawing is on screen and laid out. */
const timed: typeof renderRecords = async (...given) => {
  const from = performance.now();
  const outcome = await renderRecords(...given);
  // The panel shows it in the next turns of the same task.
  void Promise.resolve().then(() => undefined).then(() => undefined).then(() => undefined).then(() => {
    void document.body.offsetHeight;
    drawings.push(performance.now() - from);
  });
  return outcome;
};

function Page() {
  const [on, setOn] = useState(loop.on);
  return (
    <main style={{ padding: 16, color: 'var(--text)', background: 'var(--surface)', minHeight: '100vh', boxSizing: 'border-box' }}>
      <p style={{ margin: '0 0 12px' }}>
        Made-up data. <button type="button" onClick={() => { loop.on = !on; setOn(!on); }}>{on ? 'Pause' : 'Go on'}</button>
      </p>
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 12, alignItems: 'flex-start' }}>
        {TILES.map((tile, i) => (
          <div key={tile.id} data-tile={tile.id} style={{ width: tile.width, height: tile.height, border: '1px solid var(--line)', borderRadius: 6, overflow: 'hidden', resize: 'both' }}>
            <DataPanel hostId={HOST} space="/work" panelId={tile.id} focused={false} entry={entry(tile)} session={1} connected port={ports[i]!} draw={timed} />
          </div>
        ))}
      </div>
    </main>
  );
}

if (query.has('light')) {
  const light = { '--ink': '#ffffff', '--surface': '#f6f6fa', '--raised': '#e9e9f1', '--text': '#1b1c24', '--text-muted': '#565869',
    '--control-border': '#8a8c9c', '--lavender': '#5148c7', '--selection': '#5148c733', '--danger': '#b3261e' };
  for (const [name, value] of Object.entries(light)) document.documentElement.style.setProperty(name, value);
}
createRoot(document.getElementById('root')!).render(<Page />);
