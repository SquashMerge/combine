import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../../src/shell/App';
import type { ConnectionState } from '../../src/model/hosts';
import { parseDecimalU64 } from '../../src/model/ids';
import { MemoryAboutPort } from '../support/memoryAboutPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

const NO_FAILURE: ConnectionState = { kind: 'connected' };

async function mount(about?: MemoryAboutPort, other: ConnectionState = NO_FAILURE) {
  const hosts = snapshot([
    { ...host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, '/src/alpha', [terminal('t1', 'first', 'cmd')])]),
      backend: { id: 'herdr-core', instance: 'core-instance-4711' } },
    host('box', HOST_B, other, []),
  ]);
  const view = render(
    <>
      <textarea aria-label="typing here" />
      <App
        port={new MemoryHostsPort(hosts)}
        clientStatePort={new MemoryClientStatePort()}
        layoutPort={new MemoryLayoutPort()}
        terminalPort={new MemoryTerminalPort()}
        {...(about === undefined ? {} : { aboutPort: about })}
      />
    </>,
  );
  const typing = screen.getByRole('textbox', { name: 'typing here' });
  typing.focus();
  await screen.findByRole('navigation', { name: 'Spaces' });
  await act(async () => {});
  return { typing, view };
}

const dialog = () => screen.queryByRole('dialog', { name: 'About Combine' });
const notice = () => screen.queryByRole('region', { name: 'Combine’s license' });
const press = (name: string, within_: HTMLElement = document.body) =>
  fireEvent.click(within(within_).getByRole('button', { name }));

beforeEach(() => {
  installTerminalDom();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('has neither About nor the notice where nobody gave it the port', async () => {
  await mount();
  expect(notice()).toBeNull();
  expect(screen.queryByRole('status', { name: 'License' })).toBeNull();
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  fireEvent.change(await screen.findByRole('combobox'), { target: { value: 'about' } });
  expect(screen.queryByRole('option', { name: /About Combine/ })).toBeNull();
});

it('opens from the app menu, takes the focus and gives it back', async () => {
  const about = new MemoryAboutPort();
  const { typing } = await mount(about);
  expect(notice()).toBeNull();
  act(() => about.request());
  expect(document.activeElement).toBe(within(dialog()!).getByRole('heading', { name: 'About Combine' }));
  // A second one opens nothing more.
  act(() => about.request());
  expect(screen.getAllByRole('dialog')).toHaveLength(1);
  fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
  expect(dialog()).toBeNull();
  expect(document.activeElement).toBe(typing);
});

it('opens from the palette and from Settings, whose place it takes', async () => {
  const about = new MemoryAboutPort();
  const { typing } = await mount(about);
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const search = await screen.findByRole('combobox');
  fireEvent.change(search, { target: { value: 'about' } });
  fireEvent.keyDown(search, { key: 'Enter' });
  expect(dialog()).not.toBeNull();
  // Nothing else opens over it.
  fireEvent.keyDown(window, { key: ',', metaKey: true });
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  expect(screen.getAllByRole('dialog')).toHaveLength(1);
  press('Close');
  expect(document.activeElement).toBe(typing);

  fireEvent.keyDown(window, { key: ',', metaKey: true });
  await act(async () => {});
  press('About Combine', screen.getByRole('dialog', { name: 'Settings' }));
  expect(screen.queryByRole('dialog', { name: 'Settings' })).toBeNull();
  expect(dialog()!.contains(document.activeElement)).toBe(true);
  press('Close');
  expect(document.activeElement).toBe(typing);
});

it('opens neither from the menu nor by Cmd+, over the palette', async () => {
  const about = new MemoryAboutPort();
  await mount(about);
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const search = await screen.findByRole('combobox');
  act(() => about.request());
  fireEvent.keyDown(window, { key: ',', metaKey: true });
  expect(screen.getAllByRole('dialog')).toEqual([screen.getByRole('dialog', { name: 'Command palette' })]);
  expect(document.activeElement).toBe(search);
  fireEvent.keyDown(search, { key: 'Escape' });
  act(() => about.request());
  expect(dialog()).not.toBeNull();
});

it('shows the build, copies it without the hosts, and says of a host only what it told', async () => {
  const writeText = vi.fn(async (_text: string) => undefined);
  vi.stubGlobal('navigator', Object.assign(Object.create(navigator) as object, { clipboard: { writeText } }));
  const about = new MemoryAboutPort();
  await mount(about, { kind: 'failed', message: 'protocol version mismatch: client 33, daemon 29', detail: null });
  act(() => about.request());
  const text = dialog()!.textContent!;
  for (const part of ['9.8.7', 'Commitc0ffee00c0ffProtocol', 'macConnected, protocol 33', 'boxProtocol version mismatch: client 33, daemon 29',
    '© 2030 Example Works, Inc', 'Licensor: licensor.example', 'help@licensor.example', 'The text of the LICENSE governs.']) expect(text).toContain(part);
  expect(text).not.toContain('core-instance-4711');
  expect(text).not.toContain('2017');
  await act(async () => press('Copy for a bug report'));
  expect(writeText).toHaveBeenCalledExactlyOnceWith(`Combine 9.8.7\nCommit: ${about.info.commit}\nProtocol: 33\nBuilt for: linux x86_64`);
  expect(screen.getByText('Copied')).toBeTruthy();
  writeText.mockRejectedValueOnce(new Error('denied'));
  await act(async () => press('Copy for a bug report'));
  expect(screen.getByText("Couldn't copy: denied")).toBeTruthy();
});

it('shows the versions each connected host tells, as they are now', async () => {
  const about = new MemoryAboutPort();
  const herdrCore = (daemonVersion: string | null, version: string | null) =>
    ({ id: 'herdr-core', instance: 'core-1', version, daemonVersion });
  const mac = (daemonVersion: string | null, version: string | null, spacesLive = true) =>
    ({ ...host('mac', HOST_A, NO_FAILURE, []), spacesLive, backend: herdrCore(daemonVersion, version) });
  const box = { ...host('box', HOST_B, { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 }, []),
    backend: herdrCore('0.3.2', '0.9.0') };
  const port = new MemoryHostsPort(snapshot([mac('0.3.0', '0.9.4'), box]));
  render(<App port={port} clientStatePort={new MemoryClientStatePort()} layoutPort={new MemoryLayoutPort()}
    terminalPort={new MemoryTerminalPort()} aboutPort={about} />);
  await screen.findByRole('navigation', { name: 'Spaces' });
  await act(async () => {});
  act(() => about.request());
  const lines = () => [...within(dialog()!).getByRole('region', { name: 'Hosts' }).querySelectorAll('dl > div')].map((row) => row.textContent);
  const boxLine = 'boxDropped: connection closed. Retrying in 4 s.';
  expect(lines()).toEqual(['macConnected, protocol 33Daemon 0.3.0herdr-core 0.9.4', boxLine]);

  let revision = 10;
  const push = (...hosts: Parameters<typeof snapshot>[0]) =>
    act(() => port.push({ ...snapshot(hosts), revision: parseDecimalU64(String((revision += 1))) }));
  // The core restarted as another release, and the daemon is one that doesn't say.
  push(mac(null, '0.9.5'), box);
  expect(lines()).toEqual(['macConnected, protocol 33Daemon version unknownherdr-core 0.9.5', boxLine]);
  push(mac('0.3.1', null), { ...box, connection: NO_FAILURE, spacesLive: true });
  expect(lines()).toEqual(['macConnected, protocol 33Daemon 0.3.1herdr-core version unknown', 'boxConnected, protocol 33Daemon 0.3.2herdr-core 0.9.0']);
  // Connected again, and nothing said yet: the versions of before may be old.
  push(mac('0.3.1', '0.9.5', false), box);
  expect(lines()).toEqual(['macConnected, protocol 33', boxLine]);
  expect(within(dialog()!).queryByRole('alert')).toBeNull();
});

it('says when the build has no commit and when it can’t be read', async () => {
  const about = new MemoryAboutPort({ commit: null });
  const { view } = await mount(about);
  act(() => about.request());
  expect(dialog()!.textContent).toContain('Not recorded in this build');
  view.unmount();
  vi.spyOn(console, 'error').mockImplementation(() => undefined);
  const broken = new MemoryAboutPort({ noticeDue: true });
  broken.loadError = new Error('gone');
  await mount(broken);
  expect(notice()).toBeNull();
  act(() => broken.request());
  expect(within(dialog()!).getByRole('alert').textContent).toContain('gone');
});

it('shows both texts whole, with the keyboard, and reads the long one once', async () => {
  const about = new MemoryAboutPort();
  about.notices = vi.fn(about.notices);
  await mount(about);
  act(() => about.request());
  press('Read the LICENSE');
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'LICENSE' }));
  const license = screen.getByRole('region', { name: 'LICENSE' });
  expect(license.textContent).toBe(about.info.license);
  // Tab goes through Back, Close and the text, and round.
  const at = [0, 1, 2, 3].map(() => {
    fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
    return (document.activeElement!.getAttribute('title') ?? document.activeElement!.textContent!).slice(0, 5);
  });
  expect(at).toEqual(['Back', 'Close', 'Busin', 'Back']);
  press('Back');
  for (let time = 0; time < 2; time += 1) {
    await act(async () => press('Third-party notices'));
    expect(screen.getByRole('region', { name: 'THIRD-PARTY-NOTICES.txt' }).textContent).toBe('Third-party notices, whole\n');
    press('Back');
  }
  expect(about.notices).toHaveBeenCalledOnce();
});

it('reads the third-party notices again after a failure', async () => {
  const about = new MemoryAboutPort();
  about.notices = vi.fn(about.notices).mockRejectedValueOnce(new Error('no'));
  await mount(about);
  act(() => about.request());
  await act(async () => press('Third-party notices'));
  expect(screen.getByRole('alert').textContent).toContain('no');
  press('Back');
  await act(async () => press('Third-party notices'));
  expect(screen.getByRole('region', { name: 'THIRD-PARTY-NOTICES.txt' })).toBeTruthy();
});

it('shows the notice beside the work: no focus, no dialog, and OK leaves the focus where it was', async () => {
  const about = new MemoryAboutPort({ noticeDue: true });
  const { typing } = await mount(about);
  const shown = notice()!;
  expect(shown.closest('[role="status"]')).not.toBeNull();
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(document.activeElement).toBe(typing);
  // Reading more closes nothing.
  press('About Combine', shown);
  press('Close');
  expect(notice()).not.toBeNull();
  expect(about.closes).toBe(0);
  const ok = within(shown).getByRole('button', { name: 'OK' });
  expect(fireEvent.mouseDown(ok)).toBe(false);
  fireEvent.click(ok);
  await act(async () => {});
  expect(notice()).toBeNull();
  expect(about.closes).toBe(1);
  expect(document.activeElement).toBe(typing);
  // The region stays for a screen reader, empty.
  expect(screen.getByRole('status', { name: 'License' }).textContent).toBe('');
});

it('hands the focus on when OK is pressed by the keyboard', async () => {
  await mount(new MemoryAboutPort({ noticeDue: true }));
  const ok = within(notice()!).getByRole('button', { name: 'OK' });
  ok.focus();
  fireEvent.click(ok);
  expect(notice()).toBeNull();
  const next = document.activeElement!;
  expect(next.tagName).toBe('BUTTON');
  expect(screen.getByRole('navigation', { name: 'Spaces' }).contains(next)).toBe(true);
  expect(screen.getByRole('status', { name: 'License' }).compareDocumentPosition(next) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
});

it('goes also when that can’t be remembered, with no error over the work', async () => {
  const logged = vi.spyOn(console, 'error').mockImplementation(() => undefined);
  const about = new MemoryAboutPort({ noticeDue: true });
  about.closeError = new Error('read-only');
  await mount(about);
  press('OK');
  await act(async () => {});
  expect(notice()).toBeNull();
  expect(screen.queryByRole('alert')).toBeNull();
  expect(logged).toHaveBeenCalled();
});
