/** App URLs in the Web tab (#520): their tabs, the first click, what is said of them, and changing the list. */
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AppState, AppUrlEntry } from '../../src/model/appUrls';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelList } from '../../src/model/panels';
import type { PageEvent } from '../../src/model/webPage';
import { AppUrls } from '../../src/panels/appUrls';
import { WebPages } from '../../src/panels/webPages';
import { WebTile } from '../../src/shell/WebTile';
import { MemoryAppUrlPort } from '../support/memoryAppUrlPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';
import { HOST_A, HOST_B } from '../support/snapshots';

const SPACE = '/work';
const SHOP: AppUrlEntry = { name: 'Shop', url: 'http://localhost:3000/', ports: [], allowed: true };
const ADMIN: AppUrlEntry = { name: 'Admin', url: 'http://localhost:4000/', ports: [4001], allowed: true };
const NEW: AppUrlEntry = { name: 'Docs', url: 'http://localhost:5000/', ports: [], allowed: true };
const PANEL = 'app/http://localhost:3000/';
const board = {
  space: SPACE, closedPanels: [], skipped: [], error: null,
  panels: [{
    id: 'board', title: 'Board', renderer: 'web', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent', plugin: null,
  }],
} as PanelList;

let web: MemoryWebPagePort;
let port: MemoryAppUrlPort;
let pages: WebPages;
let apps: AppUrls;
let links: MemoryOpenUrlPort;
let chosen: string | null;
let shown: ReturnType<typeof render>;
let host: { name: string; connected: boolean };

const tile = (space = { hostId: HOST_A as HostId, path: SPACE }) => (
  <WebTile
    pages={pages} apps={apps} nameOfHost={(id) => (id === HOST_B ? 'attic' : 'studio')} severalHosts space={space} list={board} host={host}
    chosen={chosen} onChoose={(entry) => { chosen = entry; }} onFocusTile={vi.fn()} openUrlPort={links}
  />
);
const draw = () => { shown.rerender(tile()); };
const list = (urls: AppUrlEntry[], problem: string | null = null) => act(() => port.list(HOST_A, SPACE, urls, problem));
const settle = () => act(async () => { await Promise.resolve(); await Promise.resolve(); });
const say = (event: PageEvent) => act(() => web.say(PANEL, event));
const app = (state: AppState) => say({ type: 'app', app: state });
const loaded = () => {
  say({ type: 'loading', version: '' });
  say({ type: 'loaded', version: '' });
};
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });
const press = async (name: string | RegExp) => {
  fireEvent.click(button(name));
  await settle();
};
const pick = async (name: string) => {
  fireEvent.click(button('Page actions'));
  fireEvent.click(screen.getByRole('menuitem', { name }));
  await settle();
};
const answer = async (kind: 'saved' | 'approved' = 'saved', approved = true) => {
  act(() => port.say(kind === 'saved' ? { kind, hostId: HOST_A, request: port.last, approved } : { kind, hostId: HOST_A, request: port.last }));
  await settle();
};
const refuse = async (message: string) => {
  act(() => port.say({ kind: 'error', hostId: HOST_A, request: port.last, code: 'setting_conflict', message }));
  await settle();
};
const words = () => document.querySelector('.web-hole')!.textContent;

beforeEach(async () => {
  web = new MemoryWebPagePort();
  port = new MemoryAppUrlPort();
  links = new MemoryOpenUrlPort();
  // The app has one view for both kinds, so what it says of an app comes the same way.
  port.onOpen = (page) => { void web.open(page, { x: 0, y: 0, width: 0, height: 0, under: false }); };
  apps = new AppUrls(port);
  pages = new WebPages(apps.pagePort(web));
  apps.follow(pages);
  chosen = null;
  host = { name: 'studio', connected: true };
  await Promise.resolve();
  shown = render(tile());
});
afterEach(() => {
  shown.unmount();
  pages.dispose();
  apps.dispose();
});

describe('the strip', () => {
  it('has the apps first, in their order, without a close button', async () => {
    list([ADMIN, SHOP]);
    const tabs = screen.getAllByRole('tab').map((tab) => tab.textContent);
    expect(tabs).toEqual(['Admin · studio', 'Shop · studio', 'Board']);
    expect(screen.queryByRole('button', { name: 'Close page Shop' })).toBeNull();
    await settle();
    // Only the one that is seen is opened, and only then does a port of this Mac open.
    expect(port.of('open').map(({ app: one }) => one.name)).toEqual(['Admin']);
    expect(port.of('open')[0]!.app.ports).toEqual([4001]);
  });

  it('says why the settings can’t be used, and takes no more than eight', async () => {
    list([], 'app URL 2: the port must be a number');
    expect(screen.getByRole('alert').textContent).toContain('app URL 2: the port must be a number');
    expect(button('Add app URL…').disabled).toBe(true);
    list(Array.from({ length: 8 }, (_, at) => ({ ...SHOP, url: `http://localhost:${3000 + at}/` })));
    expect(button('Add app URL…')).toMatchObject({ disabled: true, title: 'A space has at most 8 app URLs' });
    await settle();
  });
});

describe('a URL that came with the project', () => {
  it('opens nothing before the click, and what was seen is what is allowed', async () => {
    list([{ ...ADMIN, allowed: false }]);
    await settle();
    expect(screen.getByRole('tab', { name: /Admin/ }).textContent).toContain('waits for you');
    const card = screen.getByRole('region', { name: 'Open this app?' });
    expect(card.textContent).toContain('This address came with the project.');
    expect(card.textContent).toContain('http://localhost:4000/ on studio, with port 4001');
    expect(port.of('open')).toEqual([]);
    fireEvent.click(within(card).getByRole('button', { name: 'Open' }));
    await settle();
    expect(port.of('approve')[0]!.app).toMatchObject({ url: ADMIN.url, ports: [4001] });
    await refuse('The settings changed.');
    expect(within(screen.getByRole('region')).getByRole('alert').textContent).toBe('The settings changed.');
    await press('Open');
    list([ADMIN]);
    await answer('approved');
    expect(port.of('open')).toHaveLength(1);
    // Taken back, it ends and asks again.
    list([{ ...ADMIN, allowed: false }]);
    expect(web.of('drop')).toHaveLength(1);
    expect(screen.getByRole('region', { name: 'Open this app?' })).toBeTruthy();
  });

  it('waits while its host is away', () => {
    host = { name: 'studio', connected: false };
    chosen = PANEL;
    draw();
    list([{ ...SHOP, allowed: false }]);
    expect(button('Open').disabled).toBe(true);
  });
});

describe('the page', () => {
  beforeEach(async () => {
    list([SHOP]);
    await settle();
  });

  it('says where it is, and goes back, forward and again', async () => {
    loaded();
    app({ type: 'at', address: 'http://localhost:3000/cart', back: true, forward: false });
    expect(document.querySelector('.web-head')!.textContent).toContain('localhost:3000/carton studio');
    expect(button('Forward').disabled).toBe(true);
    await press('Back');
    expect(port.of('step')).toEqual([{ call: 'step', url: SHOP.url, opened: 2, step: 'back' }]);
    await press('Reload');
    expect(web.of('reload', PANEL)).toHaveLength(1);
  });

  it("says when WebKit's sandbox isn't there, and a press explains it", async () => {
    loaded();
    expect(screen.queryByRole('button', { name: 'without sandbox' })).toBeNull();
    say({ type: 'loaded', version: '', unsandboxed: true });
    await press('without sandbox');
    expect(screen.getByText("WebKit's extra sandbox isn't available here.")).toBeTruthy();
  });

  it('clears its data after a question, and says when it is still there', async () => {
    loaded();
    const clear = async (): Promise<void> => {
      await pick('Clear page data…');
      await press('Clear');
    };
    web.clearFails = 'could not write app-stores.json';
    await clear();
    expect(screen.getByRole('alert').textContent).toBe("The page's data may still be there: could not write app-stores.json");
    web.clearFails = null;
    await clear();
    expect(web.of('clear', PANEL)).toHaveLength(2);
    expect(screen.queryByRole('alert')).toBeNull();
    say({ type: 'cleared' });
    expect(screen.getByText("The page's data was cleared.")).toBeTruthy();
  });

  it('says what came of clearing also before it was ever allowed', async () => {
    list([{ ...ADMIN, allowed: false }]);
    chosen = 'app/http://localhost:4000/';
    draw();
    web.clearFails = 'could not write app-stores.json';
    await pick('Clear page data…');
    await press('Clear');
    expect(screen.getByRole('alert').textContent).toContain('could not write app-stores.json');
    web.clearFails = null;
    await pick('Clear page data…');
    await press('Clear');
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByText("The page's data was cleared.")).toBeTruthy();
  });

  it('says that nobody answers, and is shown once somebody does', () => {
    say({ type: 'loading', version: '' });
    expect(words()).toBe('Loading the page…');
    app({ type: 'nobody_answers' });
    expect(words()).toContain('Nothing is answering on localhost:3000 on studio.');
    fireEvent.click(button('Try again'));
    expect(web.of('reload', PANEL)).toHaveLength(1);
    say({ type: 'loaded', version: '' });
    expect(words()).toBe('');
  });

  it('says who has the port, and that the host is away and back', () => {
    app({ type: 'port_taken', port: 3000, by: 'node' });
    expect(words()).toContain('node on this Mac already uses port 3000');
    say({ type: 'waiting' });
    host = { name: 'studio', connected: false };
    draw();
    expect(words()).toContain("studio isn't connected. The page opens when it is back.");
    loaded();
    expect(words()).toBe('');
  });

  it('offers a link out of the app to the browser, and never opens it by itself', async () => {
    loaded();
    say({ type: 'link', address: 'https://example.com/' });
    expect(links.urls).toEqual([]);
    await press('Open in browser');
    expect(links.urls).toEqual(['https://example.com/']);
  });

  it('starts anew with other ports, stays with another name, and ends when it is removed', async () => {
    loaded();
    list([{ ...SHOP, name: 'Store' }]);
    expect(port.of('open')).toHaveLength(1);
    list([{ ...SHOP, ports: [4000] }]);
    await settle();
    expect(port.of('open').map(({ opened, app: one }) => [opened, one.ports])).toEqual([[2, []], [3, [4000]]]);
    list([]);
    expect(web.of('drop', PANEL)).toHaveLength(1);
    expect(screen.queryByRole('tab', { name: /Shop/ })).toBeNull();
  });

  it('keeps its tab while the connection is lost, and drops one that was removed meanwhile', async () => {
    act(() => port.say({ kind: 'disconnected', hostId: HOST_A }));
    expect(screen.getByRole('tab', { name: /Shop/ })).toBeTruthy();
    app({ type: 'removed' });
    expect(screen.queryByRole('tab', { name: /Shop/ })).toBeNull();
    // With a list of this connection the host tells it itself.
    list([SHOP]);
    await settle();
    app({ type: 'removed' });
    expect(words()).toContain("isn't in the space's settings any more");
    // The space was gone for a moment: with its list the page opens again.
    const opened = port.of('open').length;
    list([SHOP]);
    await settle();
    expect(port.of('open')).toHaveLength(opened + 1);
  });

  it('says that its host is away rather than what kept it from opening before', () => {
    app({ type: 'port_taken', port: 3000, by: 'node' });
    host = { name: 'studio', connected: false };
    draw();
    expect(words()).toContain("studio isn't connected");
  });

  it('is drawn in one tile only', () => {
    loaded();
    const second = render(tile());
    const drawn = [shown, second].map(({ container }) => container.querySelector('.web-page')!.getAttribute('data-drawn'));
    expect(drawn).toEqual([null, 'true']);
    second.unmount();
  });

  it('takes the port over from another host’s app when the user says so', async () => {
    vi.useFakeTimers();
    try {
      const other = { hostId: HOST_B as HostId, path: SPACE };
      act(() => port.list(HOST_B, SPACE, [SHOP, ADMIN]));
      const second = render(tile(other));
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      act(() => web.say(PANEL, { type: 'app', app: { type: 'port_of_host', port: 3000, hostId: HOST_A, stays: false } }));
      expect(second.container.textContent).toContain('is in use for an app on studio');
      fireEvent.click(within(second.container).getByRole('button', { name: 'Open this one instead' }));
      expect(web.of('drop', PANEL)).toEqual([{ call: 'drop', panel: PANEL, opened: 2 }]);
      expect(words()).toContain('You stopped the page.');
      await act(async () => { await vi.advanceTimersByTimeAsync(200); });
      expect(web.last('reload')).toMatchObject({ panel: PANEL, opened: 3 });
      second.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it('is told that it is seen also while it can’t be shown, so that it is tried again', () => {
    const hole = document.querySelector<HTMLElement>('.web-hole')!;
    hole.getBoundingClientRect = () => new DOMRect(1, 2, 300, 200);
    app({ type: 'nobody_answers' });
    expect(web.last('show')).toMatchObject({ panel: PANEL, visible: true });
    expect(document.documentElement.hasAttribute('data-web-hole')).toBe(false);
    loaded();
    expect(document.documentElement.hasAttribute('data-web-hole')).toBe(true);
    shown.rerender(<p />);
    expect(web.last('show')).toMatchObject({ visible: false });
  });
});

describe('changing the list', () => {
  const type = (label: string | RegExp, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

  it('adds one as it is typed, shows a refusal, and then goes to its tab', async () => {
    list([SHOP]);
    await press('Add app URL…');
    const dialog = screen.getByRole('dialog', { name: 'Add app URL' });
    expect(button('Save').disabled).toBe(true);
    type('Name', ' Docs ');
    type('Address', '5000');
    type(/Other ports/, 'x');
    await press('Save');
    expect(within(dialog).getByRole('alert').textContent).toContain('numbers from 1 to 65535');
    expect(port.of('save')).toEqual([]);
    type(/Other ports/, '');
    await press('Save');
    expect(port.of('save')).toEqual([{ call: 'save', expected: [SHOP], urls: [SHOP, { name: 'Docs', url: 'http://localhost:5000/', ports: [] }] }]);
    await refuse('The list changed meanwhile.');
    expect(within(dialog).getByRole('alert').textContent).toBe('The list changed meanwhile.');
    await press('Save');
    await answer();
    expect(screen.queryByRole('dialog')).toBeNull();
    list([SHOP, NEW]);
    expect(chosen).toBe('app/http://localhost:5000/');
  });

  it('edits one, and forgets the data only of an address that is gone', async () => {
    list([SHOP]);
    await pick('Edit…');
    type('Name', 'Store');
    await press('Save');
    await answer();
    expect(port.of('save')[0]!.urls).toEqual([{ name: 'Store', url: SHOP.url, ports: [] }]);
    expect(port.of('forget')).toEqual([]);
    await pick('Edit…');
    // The same address in other words is the same; another path is another, and the dialog says so.
    expect(screen.queryByText(/sign-ins included, is deleted/)).toBeNull();
    type('Address', 'localhost:3000');
    expect(screen.queryByText(/sign-ins included, is deleted/)).toBeNull();
    type('Address', 'localhost:3000/shop');
    expect(screen.getByText(/sign-ins included, is deleted/)).toBeTruthy();
    await press('Save');
    await answer();
    expect(port.of('forget')).toEqual([{ call: 'forget', url: SHOP.url }]);
  });

  it('goes to the tab of an address that was changed, not to the first', async () => {
    chosen = 'app/http://localhost:4000/';
    draw();
    list([SHOP, ADMIN]);
    await pick('Edit…');
    type('Address', 'localhost:5000');
    await press('Save');
    list([SHOP, NEW]);
    expect(chosen).toBe('app/http://localhost:5000/');
    await answer();
  });

  it('changes the list the dialog showed, whatever another window did since', async () => {
    list([SHOP]);
    await pick('Edit…');
    type('Name', 'Store');
    // Another window gives it a port, and then takes it out.
    list([{ ...SHOP, ports: [5000] }]);
    await press('Save');
    const save = { call: 'save', expected: [SHOP], urls: [{ name: 'Store', url: SHOP.url, ports: [] }] };
    expect(port.of('save')).toEqual([save]);
    await refuse('They changed.');
    list([]);
    await press('Save');
    expect(port.of('save')).toEqual([save, save]);
    await refuse('They changed.');
    expect(port.of('forget')).toEqual([]);
    await press('Cancel');
    list([SHOP, ADMIN]);
    await pick('Remove…');
    list([SHOP]);
    // In WebKit a button let go elsewhere leaves the focus on the question, which still has the keys.
    screen.getByRole('alertdialog').focus();
    fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
    expect(document.activeElement).toBe(button('Cancel'));
    await press('Remove');
    expect(port.of('save')[2]).toEqual({ call: 'save', expected: [SHOP, ADMIN], urls: [ADMIN] });
  });

  it('can’t be left while it saves, and another window’s new entry isn’t taken for its own', async () => {
    list([SHOP]);
    await press('Add app URL…');
    const dialog = screen.getByRole('dialog');
    type('Name', 'Docs');
    type('Address', '5000');
    // As in WebKit, where a pressed button gives the focus to what is around it.
    dialog.focus();
    await press('Save');
    expect(button('Cancel').disabled).toBe(true);
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(screen.getByRole('dialog')).toBe(dialog);
    list([SHOP, ADMIN]);
    expect(chosen).toBe(PANEL);
    await refuse('They changed.');
    expect(document.activeElement).toBe(dialog);
    fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(button('Save'));
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('closes by a press on the backdrop only when it begins and ends there, and keeps the focus while it saves', async () => {
    list([SHOP]);
    await press('Add app URL…');
    type('Name', 'Docs');
    const backdrop = document.querySelector('.confirm-backdrop')!;
    const drag = (from: Element, to: Element): boolean => {
      const moves = fireEvent.mouseDown(from);
      fireEvent.mouseUp(to);
      // Where the two differ, the click is on what is around both.
      fireEvent.click(from === to ? to : backdrop);
      return moves;
    };
    const address = screen.getByLabelText('Address');
    drag(address, backdrop);
    drag(backdrop, address);
    expect(screen.getByRole('dialog').isConnected).toBe(true);
    await press('Save');
    // The browser's own move of the focus is held back.
    expect(drag(backdrop, backdrop)).toBe(false);
    expect(screen.getByRole('dialog').contains(document.activeElement)).toBe(true);
    await refuse('They changed.');
    drag(backdrop, backdrop);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('says when the approval of a saved list wasn’t recorded', async () => {
    list([SHOP]);
    await press('Add app URL…');
    type('Name', 'Docs');
    type('Address', '5000');
    await press('Save');
    list([SHOP, { ...NEW, allowed: false }]);
    await answer('saved', false);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.getByRole('alert').textContent).toContain("Docs was saved, but studio couldn't record what you allowed.");
    await press('Dismiss');
    await pick('Remove…');
    await press('Remove');
    list([SHOP]);
    await answer('saved', false);
    expect(screen.getByRole('alert').textContent).toContain('it opens without asking');
  });

  it('moves one, and says why when it can’t', async () => {
    list([SHOP, ADMIN]);
    fireEvent.click(button('Page actions'));
    expect(screen.getByRole('menuitem', { name: 'Move left' }).getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(screen.getByRole('menuitem', { name: 'Move right' }));
    await settle();
    expect(port.of('save')[0]!.urls).toEqual([ADMIN, SHOP]);
    act(() => port.say({ kind: 'disconnected', hostId: HOST_A }));
    await settle();
    expect(screen.getByRole('alert').textContent).toContain('The connection to the host was lost');
  });

  it('removes one after a question, with its data', async () => {
    list([SHOP, ADMIN]);
    await pick('Remove…');
    expect(screen.getByRole('alertdialog').textContent).toContain('Remove Shop?');
    await press('Remove');
    expect(port.of('save')[0]!.urls).toEqual([ADMIN]);
    expect(port.of('forget')).toEqual([]);
    await answer();
    expect(port.of('forget')).toEqual([{ call: 'forget', url: SHOP.url }]);
  });

  it('closes with Escape and gives the focus back', async () => {
    const add = button('Add app URL…');
    add.focus();
    await press('Add app URL…');
    expect(document.activeElement).toBe(screen.getByLabelText('Name'));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(add);
  });
});
