/**
 * App URLs in the Web tab, in a real layout engine (#520): `?scene=` and a name in `SCENES` draws one
 * state to look at, with `&light`. A striped box stands for the page's native view. `&press=` opens
 * something by its label first. `?check` with a scene tells whether an app's line fits at every width. All apps are made up.
 */
import { createRoot } from 'react-dom/client';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import type { AppState, AppUrlEntry } from '../../src/model/appUrls';
import type { HostId } from '../../src/model/ids';
import { resolveLook } from '../../src/model/look';
import type { PanelList } from '../../src/model/panels';
import type { OpenedPage, PageEvent, PagePlace } from '../../src/model/webPage';
import { AppUrls } from '../../src/panels/appUrls';
import { WebPages } from '../../src/panels/webPages';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { WebTile } from '../../src/shell/WebTile';
import { MemoryAppUrlPort } from '../support/memoryAppUrlPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';
import { HOST_A, HOST_B } from '../support/snapshots';
import { headFaults } from './headFits';

const QUERY = new URLSearchParams(location.search);
const SPACE = '/src/widgets';
const SHOP: AppUrlEntry = { name: 'Shop', url: 'http://localhost:3000/', ports: [4000], allowed: true };
const ADMIN: AppUrlEntry = { name: 'Admin', url: 'http://localhost:3001/admin', ports: [], allowed: true };
const app = (state: AppState): PageEvent => ({ type: 'app', app: state });
const LOADED: PageEvent[] = [{ type: 'loading', version: '' }, { type: 'loaded', version: '' }, app({ type: 'at', address: 'http://localhost:3000/cart?item=12', back: true, forward: false })];

interface Scene { urls: AppUrlEntry[]; events?: PageEvent[]; problem?: string; away?: boolean; empty?: boolean }
const SCENES: Record<string, Scene> = {
  loaded: { urls: [SHOP, ADMIN], events: [...LOADED, { type: 'console', line: { level: 'log', text: '[vite] connected.', source: null, line: null } }] },
  unsandboxed: { urls: [SHOP, ADMIN], events: [LOADED[0]!, { type: 'loaded', version: '', unsandboxed: true }, LOADED[2]!] },
  link: { urls: [SHOP, ADMIN], events: [...LOADED, { type: 'link', address: `https://docs.example.com/${'a-long-path/'.repeat(9)}` }] },
  first: { urls: [{ ...SHOP, allowed: false }, ADMIN] },
  nobody: { urls: [SHOP], events: [app({ type: 'nobody_answers' })] },
  taken: { urls: [SHOP], events: [app({ type: 'port_taken', port: 3000, by: 'node' })] },
  other: { urls: [SHOP], events: [app({ type: 'port_of_host', port: 3000, hostId: HOST_B as HostId, stays: false })] },
  certificate: { urls: [SHOP], events: [app({ type: 'certificate' })] },
  failed: { urls: [SHOP], events: [app({ type: 'failed', text: 'too many HTTP redirects' })] },
  away: { urls: [SHOP], events: [{ type: 'waiting' }], away: true },
  problem: { urls: [], problem: 'app URL 2: the address must be on localhost, 127.0.0.1 or [::1]' },
  empty: { urls: [], empty: true },
};
const scene = SCENES[QUERY.get('scene') ?? 'loaded']!;

class StripedPort extends MemoryWebPagePort {
  private readonly view = document.createElement('div');
  constructor() {
    super();
    this.view.innerHTML = '<h1>The app itself</h1>';
    document.documentElement.append(this.view);
    this.view.hidden = true;
  }
  override async place(page: OpenedPage, place: PagePlace): Promise<void> {
    await super.place(page, place);
    const { x, y, width, height, under } = place;
    this.view.style.cssText = `position:fixed;box-sizing:border-box;overflow:hidden;pointer-events:none;left:${x}px;top:${y}px;width:${width}px;height:${height}px;`
      + `z-index:${under ? -2 : 5000};color:#123;background:repeating-linear-gradient(45deg,#fff 0 14px,#d8ecff 14px 28px)`;
  }
  override async show(page: OpenedPage, visible: boolean): Promise<void> {
    await super.show(page, visible);
    this.view.hidden = !visible || scene.events !== undefined && !scene.events.some(({ type }) => type === 'loaded');
  }
}

if (QUERY.has('light')) applyLookToRoot(document.documentElement, resolveLook({
  settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
}));
const web = new StripedPort();
const port = new MemoryAppUrlPort();
port.onOpen = (page) => {
  void web.open(page, { x: 0, y: 0, width: 0, height: 0, under: false });
  setTimeout(() => { for (const event of scene.events ?? []) web.say(page.panel, event, page.opened); }, 20);
};
const apps = new AppUrls(port);
const pages = new WebPages(apps.pagePort(web));
apps.follow(pages);
const board = { id: 'board', title: 'Release board', renderer: 'web', revision: '1', state: 'validated', error: null, createdBy: null, lifetime: 'persistent', plugin: null };
const list = { space: SPACE, panels: scene.empty === true ? [] : [board], closedPanels: [], skipped: [], error: null } as unknown as PanelList;
createRoot(document.getElementById('root')!).render(
  <div className="layout" style={{ position: 'fixed', inset: 8, display: 'flex' }}>
    <section className="tile" style={{ flex: 1, minWidth: 0 }}>
      <div className="tile-body" style={{ height: '100%' }}>
        <WebTile
          pages={pages} apps={apps} severalHosts nameOfHost={(host) => (host === HOST_B ? 'attic' : 'studio')} space={{ hostId: HOST_A, path: SPACE }} list={list}
          host={{ name: 'studio', connected: scene.away !== true }} chosen={null} onChoose={() => undefined} onClose={() => undefined}
          onFocusTile={() => undefined} openUrlPort={new MemoryOpenUrlPort()}
        />
      </div>
    </section>
  </div>,
);
setTimeout(() => port.list(HOST_A, SPACE, scene.urls, scene.problem ?? null), 50);
const button = (label: string) => [...document.querySelectorAll<HTMLButtonElement>('button')].find((one) => one.getAttribute('aria-label') === label || one.textContent === label);
(QUERY.get('press') ?? '').split('|').filter((label) => label !== '').forEach((label, at) => setTimeout(() => button(label)?.click(), 400 + at * 150));
if (QUERY.has('check')) setTimeout(() => void headFaults(document.querySelector<HTMLElement>('.tile')!).then((faults) => {
  const out = document.createElement('pre');
  out.id = 'result';
  out.style.cssText = 'position:fixed;inset:0;z-index:9999;overflow:auto;background:#fff;color:#000;margin:0';
  out.textContent = `${faults.length === 0 ? 'PASS' : 'FAIL'}\n${faults.join('\n')}`;
  document.body.append(out);
}), 600);
