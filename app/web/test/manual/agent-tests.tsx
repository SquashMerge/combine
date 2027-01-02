import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import type { AgentTest, TestPicture } from '../../src/model/agentTests';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import { defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { DecimalU64, TermId } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import { App } from '../../src/shell/App';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryAgentTestPort, agentTest } from '../support/memoryAgentTestPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, agent, space, terminal } from '../support/snapshots';
import { trackerHost } from '../support/trackerItems';

const QUERY = new URLSearchParams(location.search);
const HERE = '/home/ann/projects/bakery';
const phone = QUERY.has('phone');
const [width, height] = phone ? [390, 844] : [1000, 700];

/** A made-up page, drawn as the app would hand it over. */
async function jpeg(): Promise<TestPicture> {
  const canvas = Object.assign(document.createElement('canvas'), { width, height });
  const at = canvas.getContext('2d')!;
  const box = (color: string, x: number, y: number, w: number, h: number) => { at.fillStyle = color; at.fillRect(x, y, w, h); };
  const say = (text: string, x: number, y: number, size = 16, color = '#223') => { at.fillStyle = color; at.font = `${size}px sans-serif`; at.fillText(text, x, y); };
  box('#f6f4ef', 0, 0, width, height);
  box('#7a4a21', 0, 0, width, 64);
  say('Orders', 24, 42, 24, '#fff');
  for (let row = 0; row < 8; row += 1) {
    box('#fff', 24, 150 + row * 60, width - 48, 50);
    say(['Rye loaf', 'Baguette', 'Plum cake', 'Brioche'][row % 4]!, 40, 181 + row * 60);
    say(`${row + 2} pieces`, width - 130, 181 + row * 60, 16, '#666');
  }
  box('#fff', 24, 84, width - 190, 44);
  say('rye', 40, 112);
  box('#2f6f4f', width - 144, 84, 120, 44);
  say('Search', width - 110, 112, 16, '#fff');
  const blob = await new Promise<Blob | null>((done) => canvas.toBlob(done, 'image/jpeg', 0.8));
  return { number: 1, jpeg: new Uint8Array(await blob!.arrayBuffer()) };
}

const claude = terminal('term-1', 'claude', 'claude', 'running', agent('working'));
const shown: AgentTest = agentTest({
  space: HERE, terminal: claude.id as TermId, agentName: 'claude', width, height, title: 'Orders',
  page: phone ? { kind: 'app', url: 'http://localhost:3000/' } : { kind: 'panel', panel: 'orders' },
  step: { number: 2, of: 5, kind: 'click', on: 'Search', text: null, characters: null },
  clicked: { x: width - 84, y: 106 }, since: Date.now() - 8_000, live: QUERY.has('live'), state: QUERY.has('waits') ? 'waiting' : 'working',
});
const other = agentTest({ id: 2, space: '/home/ann/projects/flour', agent: '4', terminal: 't9' as TermId, agentName: 'codex' });
const second = { ...shown, id: 3, title: 'Order 12', step: null, clicked: null, state: 'reading' as const };
const all = QUERY.has('two') ? [shown, second, other] : [shown, other];
const tests = new MemoryAgentTestPort(all);
tests.look = async (test, seen) => {
  if (QUERY.has('fails') || (QUERY.has('next') && test === second.id)) return { kind: 'nothing', again: 2_000, picture: null };
  if (seen === 1) return new Promise(() => undefined);
  return { kind: 'picture', again: 500, picture: await jpeg() };
};

if (QUERY.has('light')) applyLookToRoot(document.documentElement, resolveLook({
  settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
}));
const layout = new MemoryLayoutPort();
layout.onWatch = (host, path, request) => setTimeout(() => layout.push(host, defaultLayoutSnapshot(path), request), 10);
const spaces = [
  space(HOST_A, HERE, [claude, terminal('term-2', 'server', 'npm run dev', 'running')]),
  space(HOST_A, '/home/ann/projects/flour', [terminal('t9', 'codex', 'codex', 'running', agent('working'))]),
];
createRoot(document.getElementById('root')!).render(
  <App
    port={new MemoryHostsPort({ revision: '1' as never, config: { path: '/cfg/hosts.json', error: null }, hosts: [trackerHost([], { spaces })] })}
    clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, {
      ...defaultClientState(), lastSpace: { spaceId: HERE, selectedAtMs: '5' as DecimalU64 },
      spaces: { [HERE]: { ...emptySpaceState(HERE), activeTerminal: claude.id } },
    }]]))}
    layoutPort={layout} terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory}
    terminalActionPort={new MemoryTerminalActionPort()} openUrlPort={new MemoryOpenUrlPort()} panelPort={new MemoryPanelPort()}
    agentTestPort={tests}
  />,
);

const wait = (ms: number) => new Promise((done) => { setTimeout(done, ms); });
// Stands in for the page that the app would have under this document.
if (QUERY.has('live')) document.documentElement.style.backgroundImage = 'repeating-linear-gradient(45deg, #f6f4ef 0 12px, #e9a 12px 24px)';
if (!QUERY.has('closed')) {
  await wait(1_500);
  document.querySelector<HTMLElement>('[data-term-id] .test-mark')!.click();
  await wait(600);
  if (QUERY.has('next')) tests.push(second, other);
  if (QUERY.has('ended')) tests.push(other);
}
document.title = 'ready';
