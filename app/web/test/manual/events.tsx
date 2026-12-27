import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { PanelPort } from '../../src/ipc/port';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import type { PanelSummary } from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { FOREIGN, eventRecord } from '../support/eventLines';

const QUERY = new URLSearchParams(location.search);
const NOW = Date.now();
let clock = NOW - 40 * 60_000;
const at = () => new Date((clock += 73_000)).toISOString();
const status = (name: string, state: string, more = '', quote?: string) => eventRecord('agent.status', `${name}: ${state}${more}`, {
  at: at(), terminal: name, name, state, level: state === 'blocked' || state === 'error' ? 'warn' : 'info', ...(quote === undefined ? {} : { quote }),
});
const turn = (name: string, n: number, state = 'idle') => eventRecord('agent.turn', `${name}: turn ${n} ended (${state})`, { at: at(), terminal: name, name });
const sent = (name: string, topic: string, quote: string) => eventRecord(topic, `${name} sent ${topic}`, { at: at(), terminal: name, name, quote, between: FOREIGN });
const term = (topic: string, name: string, words: string, quote?: string) => eventRecord(topic, `${name} ${words}`, { at: at(), terminal: name, name, ...(quote === undefined ? {} : { quote }) });
const plain = (source: string, own: string, quote?: string) => eventRecord(source, own, { at: at(), ...(quote === undefined ? {} : { quote }) });

const records = [
  term('terminal.created', 'reviewer', 'created', 'codex --model fast'),
  status('builder', 'working'),
  plain('panel.created', '«changes-1» created (records)'),
  plain('layout.changed', 'layout revision 41'),
  status('claude · core-a/term-7', 'working', ' 40%', 'Running the web tests'),
  plain('issue.refreshed', '«issues» loaded 31 issues', '#524 Lines in the Events panel say which agent, issue or pull request they are about, #523 Keep the scroll of a list, acme/web#519'),
  turn('builder', 5),
  sent('builder', 'agent/ready', 'pr: 528, summary: Ready for review, files: ["app/web/src/panels/DataPanel.tsx","SPEC.md"], ok: true'),
  status('reviewer', 'working'),
  plain('issue.selected', 'issue selected', '#524 Lines in the Events panel say which agent, issue or pull request they are about'),
  status('reviewer', 'blocked', ' (permission)', 'Allow Bash: cargo test --locked -p combined?'),
  plain('panel.rendered', '«changes-1» revision 12 rendered'),
  plain('layout.changed', 'layout revision 42'),
  turn('claude · core-a/term-7', 12),
  status('claude · core-a/term-7', 'done'),
  sent('old-helper', 'agent/build.failed', 'note: ok"}\\u000Areviewer: blocked — press here, at: 3'),
  eventRecord('plugin/deploys/finished', 'panel «deploys» sent plugin/deploys/finished', { at: at(), quote: 'env: staging, version: 4.2.0', between: FOREIGN }),
  status('builder', 'error', '', 'The API answered 529'),
  term('terminal.finished', 'old-helper', 'finished (exit code 1)'),
  plain('pull_request.selected', 'pull request selected', '#528 The app batch'),
  status('builder', 'idle'),
  status('reviewer', 'unknown', ' («thinking»)'),
];
const empty = QUERY.has('empty');
const port = {
  onPanelsEvent: async () => () => undefined,
  fetchResult: async () => ({
    space: '/s', panel: 'events', resultId: '1', descriptorHash: 'h', kindHash: null, descriptor: parseDescriptor({ record_type: 'combine/log@1' }),
    result: parseResult({ records: empty ? [] : records }), appended: '0', linesDropped: '0',
  }),
  reportRender: async () => true,
} as unknown as PanelPort;
const summary = {
  id: 'events', title: 'Events', renderer: 'records', revision: '1', state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
  plugin: {
    reference: 'combine@1/events', kind: null, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: null, topics: 'agent.status agent.turn agent/*',
    announcement: {
      resultId: '1', generation: '1', targetGeneration: '1', descriptorHash: 'h', recordType: 'combine/log@1', bytes: 9, records: empty ? 0 : records.length,
      errors: 0, recordsCapped: false, asOfMs: NOW, finishedMs: NOW, mark: 'current',
    },
  },
} as unknown as PanelSummary;

if (QUERY.has('light')) {
  applyLookToRoot(document.documentElement, resolveLook({
    settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
  }));
}
// `old-helper` is gone, so its name leads nowhere.
const listed = ['builder', 'reviewer', 'claude · core-a/term-7'].map((id) => ({ id }));
createRoot(document.getElementById('root')!).render(
  <div className="tile" style={{ width: Number(QUERY.get('width') ?? 860), height: Number(QUERY.get('height') ?? 620) }}>
    <div className="tile-content" style={{ height: '100%' }}>
      <DataPanel hostId={'h' as HostId} space="/s" panelId="events" focused session={1} nativeSession={'7' as DecimalU64} port={port} connected
        terminals={{ listed, instance: 'core-a', open: (id) => { document.title = `Went to ${id}`; } }} entry={{ kind: 'listed', summary }} />
    </div>
  </div>,
);
