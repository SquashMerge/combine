/**
 * About Combine and the notice of the license, in the whole app, with the texts the app ships:
 * `about.html` is the first start, with the notice in the rail, `?show=about` the window, and
 * `?show=license` and `?show=notices` the two texts. `&none` is a first start without a host, and
 * `&light` the light theme. The hosts are made up.
 */
import { createRoot } from 'react-dom/client';
import license from '../../../../LICENSE?raw';
import notices from '../../../../THIRD-PARTY-NOTICES.txt?raw';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import { resolveLook } from '../../src/model/look';
import { App } from '../../src/shell/App';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { MemoryAboutPort } from '../support/memoryAboutPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot, space, terminal } from '../support/snapshots';

const query = new URLSearchParams(location.search);
applyLookToRoot(document.documentElement, resolveLook({
  settings: { version: 1, theme: query.has('light') ? 'paper' : SETTINGS_DEFAULTS.theme }, herdr: null, systemDark: true, isFontAvailable: () => true,
}));

const port = new MemoryAboutPort({ version: '0.2.1', system: 'macos aarch64', license, noticeDue: true });
port.notices = async () => notices;
const backend = { id: 'herdr-core', instance: 'core-1', version: '0.9.4', daemonVersion: '0.2.1' };
const hosts = query.has('none') ? [] : [
  { ...host('laptop', HOST_A, { kind: 'connected' }, [
    space(HOST_A, '/work/ledger', [terminal('t1', 'import', 'claude'), terminal('t2', 'shell', 'zsh')]),
    space(HOST_A, '/work/widgets', [terminal('t3', 'review', 'codex')]),
  ]), backend },
  { ...host('build-box', HOST_B, { kind: 'connected' }, [space(HOST_B, '/srv/api', [])]), backend },
  host('old-server', null, { kind: 'failed', message: 'protocol version mismatch: client 29, daemon 23', detail: null }, []),
];
createRoot(document.getElementById('root')!).render(
  <App port={new MemoryHostsPort(snapshot(hosts))} clientStatePort={new MemoryClientStatePort()} layoutPort={new MemoryLayoutPort()}
    terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory} aboutPort={port} />,
);

const pause = (ms: number) => new Promise((done) => { setTimeout(done, ms); });
await pause(300);
const show = query.get('show');
if (show !== null) port.request();
await pause(100);
const name = { license: 'Read the LICENSE', notices: 'Third-party notices' }[show ?? ''];
if (name !== undefined) {
  const button = [...document.querySelectorAll<HTMLElement>('.about-dialog button')].find(({ textContent }) => textContent === name);
  const began = performance.now();
  button?.click();
  await pause(0);
  document.querySelector('.about-text')?.getBoundingClientRect();
  document.body.dataset.drawnMs = String(Math.round(performance.now() - began));
}
await pause(300);
document.body.dataset.ready = 'true';
