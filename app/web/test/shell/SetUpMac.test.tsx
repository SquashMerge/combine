import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../../src/shell/App';
import type { ConnectionState, HostView } from '../../src/model/hosts';
import type { Finding, PlanKind, SetupNow, SetupStep, StepState } from '../../src/model/setup';
import { MemoryAboutPort } from '../support/memoryAboutPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemorySetupPort, PLAN } from '../support/memorySetupPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

const GUIDE = 'https://github.com/SquashMerge/combine/blob/main/docs/install.md';
const COMBINE = '/Users/me/.local/bin/combine';
const connected: ConnectionState = { kind: 'connected' };
const thisMac = (state: ConnectionState): HostView => host('studio', HOST_A, state);

async function mount(setup: MemorySetupPort | null, hosts: HostView[] = [], about = new MemoryAboutPort()) {
  const hostsPort = new MemoryHostsPort(snapshot(hosts));
  const openUrl = new MemoryOpenUrlPort();
  render(
    <>
      <textarea aria-label="typing here" />
      <App
        port={hostsPort}
        clientStatePort={new MemoryClientStatePort()}
        layoutPort={new MemoryLayoutPort()}
        terminalPort={new MemoryTerminalPort()}
        aboutPort={about}
        openUrlPort={openUrl}
        spaceManagementPort={{ request: () => new Promise<never>(() => {}), hostsChanged: () => {} }}
        {...(setup === null ? {} : { setupPort: setup })}
      />
    </>,
  );
  screen.getByRole('textbox', { name: 'typing here' }).focus();
  await act(async () => {});
  return { hostsPort, openUrl };
}

const dialog = () => screen.queryByRole('dialog', { name: 'Set up this Mac' });
const shown = () => dialog()!.textContent;
const buttons = () => within(dialog()!).getAllByRole('button').map((button) => button.getAttribute('aria-label') ?? button.textContent);
const press = async (name: string, where: HTMLElement = dialog()!) => {
  fireEvent.click(within(where).getByRole('button', { name }));
  await act(async () => {});
};
const say = (setup: MemorySetupPort, now: SetupNow, revision?: number) => act(() => setup.say(now, revision));
const planned = (kind: PlanKind, steps: SetupStep[] = [], found: Finding[] = [], changed = false): SetupNow => ({
  kind: 'planned', changed, plan: { ...PLAN, plan: kind, steps, found, herdrCore: null },
});
async function openWith(finds: SetupNow, hosts: HostView[] = []) {
  const setup = new MemorySetupPort();
  setup.finds = finds;
  const ports = await mount(setup, hosts);
  if (hosts.length === 0) await press('Set up this Mac', screen.getByRole('navigation', { name: 'Spaces' }));
  else await fromPalette();
  return { setup, ...ports };
}
async function fromPalette() {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const search = await screen.findByRole('combobox');
  fireEvent.change(search, { target: { value: 'set up this' } });
  fireEvent.keyDown(search, { key: 'Enter' });
  await act(async () => {});
}

beforeEach(() => {
  installTerminalDom();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('takes the license’s notice from the rail once a run began, and not for one that was refused', async () => {
  const setup = new MemorySetupPort();
  setup.finds = planned('set_up', PLAN.steps);
  const about = new MemoryAboutPort({ noticeDue: true });
  await mount(setup, [], about);
  const notice = () => screen.queryByRole('region', { name: 'Combine’s license' });
  await press('Set up this Mac', screen.getByRole('navigation', { name: 'Spaces' }));
  setup.refusal = 'not now';
  await press('Set up this Mac');
  expect(notice()).not.toBeNull();
  setup.refusal = null;
  await press('Set up this Mac');
  expect(setup.asked).toEqual(['look', 'run plan-1', 'run plan-1']);
  expect(notice()).toBeNull();
  // The app remembers it with the run.
  expect(about.closes).toBe(0);
});

describe('where it is offered', () => {
  it('no_button: without the archive or on Linux there is only the guide', async () => {
    const { openUrl } = await mount(new MemorySetupPort({ kind: 'unavailable' }));
    expect(screen.queryByRole('button', { name: 'Set up this Mac' })).toBeNull();
    await press('Open the guide', document.body);
    expect(openUrl.urls).toEqual([GUIDE]);
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    fireEvent.change(await screen.findByRole('combobox'), { target: { value: 'set up this' } });
    expect(screen.queryByRole('option', { name: /Set up this Mac/ })).toBeNull();
  });

  it('is in the rail without hosts, beside the file for other machines, and never opens by itself', async () => {
    const setup = new MemorySetupPort();
    await mount(setup);
    expect(dialog()).toBeNull();
    expect(setup.asked).toEqual([]);
    expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'typing here' }));
    expect(screen.getByText(/Or add another machine to/).textContent).toBe('Or add another machine to /cfg/hosts.json.');
    expect(screen.queryByRole('button', { name: 'Open the guide' })).toBeNull();
    say(setup, { kind: 'running', plan: PLAN, steps: [], output: [] });
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'typing here' }));
  });

  it('opens from the palette with hosts too, takes the focus and gives it back', async () => {
    const { setup } = await openWith({ kind: 'is_set_up' }, [thisMac(connected)]);
    expect(setup.asked).toEqual(['look']);
    expect(document.activeElement).toBe(within(dialog()!).getByRole('heading', { name: 'Set up this Mac' }));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'typing here' }));
  });
});

describe('the app menu', () => {
  it('opens it once, but not over the palette or another dialog', async () => {
    const setup = new MemorySetupPort({ kind: 'looking' });
    const about = new MemoryAboutPort();
    await mount(setup, [thisMac(connected)], about);
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    const search = await screen.findByRole('combobox');
    act(() => setup.request());
    expect(dialog()).toBeNull();
    fireEvent.keyDown(search, { key: 'Escape' });
    act(() => about.request());
    act(() => setup.request());
    expect(dialog()).toBeNull();
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    act(() => setup.request());
    act(() => setup.request());
    expect(screen.getAllByRole('dialog')).toHaveLength(1);
    expect(document.activeElement).toBe(within(dialog()!).getByRole('heading', { name: 'Set up this Mac' }));
  });
});

describe('what was found', () => {
  it('is_set_up: says so, with the guide’s part about agents', async () => {
    const { openUrl } = await openWith({ kind: 'is_set_up' }, [thisMac(connected)]);
    expect(shown()).toContain('This Mac is set up.');
    expect(buttons()).toEqual(['Close', 'How your agents use Combine']);
    await press('How your agents use Combine');
    expect(openUrl.urls).toEqual([`${GUIDE}#register-the-mcp-server`]);
  });

  it('older_daemon: another version stops, with the guide’s part on upgrading, and nothing is run', async () => {
    const text = 'protocol version mismatch: client 32, daemon 29';
    const { setup, openUrl } = await openWith(planned('other_protocol', [], [{ code: 'other_protocol', text, command: null }]));
    expect(shown()).toContain('in another version than this app');
    expect(shown()).toContain(text);
    expect(buttons()).toEqual(['Close', 'Look again', 'Open the guide']);
    await press('Open the guide');
    expect(openUrl.urls).toEqual([`${GUIDE}#upgrading`]);
    expect(setup.asked).toEqual(['look']);
  });

  it('shows each step, the license and what stays as it is before the press, and runs that plan', async () => {
    const { setup } = await openWith({ kind: 'planned', plan: PLAN, changed: false });
    const steps = within(dialog()!).getAllByRole('listitem').map((item) => item.textContent);
    expect(steps).toHaveLength(5);
    expect(steps[3]).toBe('Start the background service, which also starts herdr-core, now and each time you log in.');
    expect(steps[4]).toContain('/cfg/hosts.json');
    expect(shown()).toContain('herdr-core is by Herdr, under the Apache License 2.0.');
    expect(shown()).toContain('It doesn’t change your shell files or your agents’ settings.');
    expect(shown()).not.toContain('nothing else');
    for (const place of ['setup-unfinished.json', '~/Library/Logs', '~/.local/share/herdr-core']) expect(shown()).toContain(place);
    expect(within(dialog()!).getByRole('heading', { name: 'License' })).toBeTruthy();
    expect(shown()).not.toMatch(/agree|accept/i);
    expect(setup.asked).toEqual(['look']);
    await press('Set up this Mac');
    expect(setup.asked).toEqual(['look', 'run plan-1']);
    // Until the app answers, a second press does nothing.
    await press('Set up this Mac');
    expect(setup.asked).toHaveLength(2);
  });

  it('shows the whole LICENSE and comes back to the plan', async () => {
    await openWith({ kind: 'planned', plan: PLAN, changed: false });
    await press('Read the LICENSE');
    expect(screen.getByRole('region', { name: 'LICENSE' }).textContent).toContain('Business Source License 1.1');
    await press('Back', screen.getByRole('dialog'));
    expect(buttons()).toContain('Set up this Mac');
  });

  it('has the license’s button before the text is there, and links it when it can’t be loaded', async () => {
    const setup = new MemorySetupPort();
    setup.finds = { kind: 'planned', plan: PLAN, changed: false };
    const about = new MemoryAboutPort();
    about.loadError = new Error('no answer');
    const { openUrl } = await mount(setup, [], about);
    await press('Set up this Mac', screen.getByRole('navigation', { name: 'Spaces' }));
    expect(shown()).toContain('Combine is under the Business Source License 1.1.');
    await press('Read the LICENSE');
    const license = () => screen.getByRole('dialog', { name: 'LICENSE' });
    expect(license().textContent).toContain('The license can’t be shown here: no answer');
    await press('Open it on GitHub', license());
    expect(openUrl.urls).toEqual(['https://github.com/SquashMerge/combine/blob/main/LICENSE']);
    await press('Back', license());
    // Asked for again with each press.
    about.loadError = null;
    await press('Read the LICENSE');
    expect(screen.getByRole('region', { name: 'LICENSE' }).textContent).toContain('Business Source License 1.1');
  });

  it.each([
    ['the mouse', (button: HTMLElement) => { fireEvent.pointerDown(button); fireEvent.mouseDown(button); },
      (button: HTMLElement) => { fireEvent.pointerUp(button); fireEvent.mouseUp(button); }],
    ['the keyboard', (button: HTMLElement) => { fireEvent.keyDown(button, { key: ' ' }); },
      (button: HTMLElement) => { fireEvent.keyUp(button, { key: ' ' }); }],
  ])('a press with %s that began on another plan runs nothing', async (_, down, up) => {
    const { setup } = await openWith({ kind: 'planned', plan: PLAN, changed: false });
    const button = () => within(dialog()!).getByRole<HTMLButtonElement>('button', { name: 'Set up this Mac' });
    const first = button();
    first.focus();
    down(first);
    say(setup, { kind: 'planned', plan: { ...PLAN, id: 'plan-2' }, changed: false });
    // A browser clicks only the element on which the press both began and ended.
    expect(first.isConnected).toBe(false);
    expect(button()).not.toBe(first);
    expect(document.activeElement).toBe(within(dialog()!).getByRole('heading', { name: 'Set up this Mac' }));
    up(button());
    fireEvent.click(first);
    expect(setup.asked).toEqual(['look']);
    await press('Set up this Mac');
    expect(setup.asked).toEqual(['look', 'run plan-2']);
  });

  it('leaves it to the finding to say what to do about a lock', async () => {
    await openWith(planned('locked', [], [{ code: 'locked', text: 'Wait a few minutes, then look again.', command: 'rmdir lock' }]));
    expect(shown()).toMatch(/Combine can’t start a setup yet\.Wait a few minutes, then look again\.rmdir lock/);
    expect(shown().match(/look again/gi)).toEqual(['look again', 'Look again']);
  });

  it('names the herdr-core it uses, and doesn’t speak of installing one', async () => {
    await openWith({
      kind: 'planned', changed: false,
      plan: { ...PLAN, steps: ['programs', 'service_file', 'start', 'host'], herdrCore: { path: '/opt/hc', version: '0.1.23' } },
    });
    expect(shown()).toContain('It uses the herdr-core you have: version 0.1.23, /opt/hc.');
    expect(shown()).not.toContain('Apache');
  });

  it.each([
    ['connect', ['host'], 'Connect this Mac'],
    ['finish', ['start', 'host'], 'Finish the setup'],
  ] as const)('has a button of its own for %s', async (kind, steps, label) => {
    const { setup } = await openWith(planned(kind, [...steps]));
    expect(within(dialog()!).getAllByRole('listitem')).toHaveLength(steps.length);
    await press(label);
    expect(setup.asked).toEqual(['look', 'run plan-1']);
  });

  it('says that nothing was done when the plan changed under the press', async () => {
    await openWith(planned('finish', ['host'], [], true));
    expect(shown()).toContain('Nothing was done yet');
    expect(buttons()).toContain('Finish the setup');
  });

  it('can be pressed again when the same plan comes back, with states left out', async () => {
    const { setup } = await openWith({ kind: 'planned', plan: PLAN, changed: false });
    await press('Set up this Mac');
    say(setup, { kind: 'planned', plan: PLAN, changed: true }, 40);
    expect(shown()).toContain('Nothing was done yet');
    await press('Set up this Mac');
    expect(setup.asked).toEqual(['look', 'run plan-1', 'run plan-1']);
    say(setup, { kind: 'added', name: 'studio', already: false, combine: COMBINE, found: [] }, 90);
    expect(shown()).toContain('This Mac is in Combine now');
  });

  it.each([
    ['stop', 'switched_off', '#macos-launchd'],
    ['stop', 'core_too_old', '#herdr-core'],
    ['stop', 'hosts_file', '#5-add-hosts'],
    ['locked', 'locked', ''],
    ['silent', 'silent', ''],
  ] as const)('%s (%s) runs nothing: what was found, another look and the guide', async (kind, code, part) => {
    const { setup, openUrl } = await openWith(planned(kind, [], [{ code, text: 'This was found', command: 'rmdir lock' }]));
    expect(shown()).toContain('This was found');
    expect(buttons()).toEqual(['Close', 'Copy this command', 'Look again', 'Open the guide']);
    await press('Open the guide');
    expect(openUrl.urls).toEqual([`${GUIDE}${part}`]);
    await press('Look again');
    expect(setup.asked).toEqual(['look', 'look']);
  });

  it('copies a command, and says when it can’t', async () => {
    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', Object.assign(Object.create(navigator), { clipboard: { writeText } }));
    await openWith(planned('locked', [], [{ code: 'locked', text: 'A lock', command: 'rmdir lock' }]));
    await press('Copy this command');
    expect(writeText).toHaveBeenCalledWith('rmdir lock');
    expect(shown()).toContain('Copied');
    writeText.mockRejectedValueOnce(new Error('not allowed'));
    await press('Copy this command');
    expect(shown()).toContain('Couldn’t copy: not allowed');
  });

  it('shows the background service’s last messages as plain text', async () => {
    await openWith({ kind: 'planned', changed: false, plan: { ...PLAN, plan: 'silent', steps: [], log: ['<b>one</b>', 'two'] } });
    expect(screen.getByRole('region', { name: 'The background service’s last messages' }).textContent).toBe('<b>one</b>\ntwo');
  });

  it('says why a press was refused, until the next state', async () => {
    const { setup } = await openWith({ kind: 'planned', plan: PLAN, changed: false });
    setup.refusal = 'a setup is already going on';
    await press('Set up this Mac');
    expect(within(dialog()!).getByRole('alert').textContent).toContain('a setup is already going on');
    say(setup, { kind: 'looking' });
    expect(within(dialog()!).queryByRole('alert')).toBeNull();
  });
});

describe('the run and its end', () => {
  const running: SetupNow = {
    kind: 'running', plan: PLAN, output: ['copied', '<i>done</i>'],
    steps: [{ step: 'programs', state: 'done' }, { step: 'herdr_core', state: 'running' }],
  };

  it('shows each step’s state and the last output, and goes on when it is closed', async () => {
    const { setup } = await openWith({ kind: 'planned', plan: PLAN, changed: false });
    screen.getByRole('button', { name: 'Close' });
    within(dialog()!).getByRole<HTMLButtonElement>('button', { name: 'Set up this Mac' }).focus();
    say(setup, running);
    const states = () => [...document.querySelectorAll('.setup-step-state')].map((each) => each.textContent);
    expect(states()).toEqual(['Done', 'Now', 'Waiting', 'Waiting', 'Waiting']);
    const status = () => within(dialog()!).getByRole('status').textContent;
    expect(status()).toBe('Setting up this Mac: step 2 of 5');
    say(setup, { ...running, steps: [{ step: 'programs', state: 'done' }] });
    expect(status()).toBe('Setting up this Mac: step 2 of 5');
    say(setup, { ...running, steps: PLAN.steps.map((step) => ({ step, state: 'done' })) });
    expect(status()).toBe('Setting up this Mac: step 5 of 5');
    say(setup, running);
    expect(screen.getByRole('region', { name: 'Output of the installation' }).textContent).toBe('copied\n<i>done</i>');
    // The pressed button is gone; the focus stays in the dialog.
    expect(document.activeElement).toBe(within(dialog()!).getByRole('heading', { name: 'Set up this Mac' }));
    await press('Close');
    await fromPalette();
    expect(states()).toHaveLength(5);
    expect(setup.asked).toEqual(['look']);
  });

  it('keeps the newest state when an older one comes late', async () => {
    const { setup } = await openWith({ kind: 'planned', plan: PLAN, changed: false });
    say(setup, running, 20);
    say(setup, { kind: 'looking' }, 19);
    expect(shown()).toContain('step 2 of 5');
  });

  it('says what quitting leaves undone, where something is installed', async () => {
    const { setup } = await openWith(running);
    expect(shown()).toContain('If you quit Combine, an installation that has begun goes on by itself, but this Mac may not be added yet.');
    say(setup, { kind: 'running', plan: { ...PLAN, plan: 'connect', steps: ['host'] }, steps: [], output: [] });
    expect(shown()).toContain('You can close this window');
    expect(shown()).not.toContain('quit');
  });

  it('gives the focus to the title when the control that has it goes, and leaves it alone otherwise', async () => {
    const added: SetupNow = { kind: 'added', name: 'studio', already: false, combine: COMBINE, found: [] };
    const { hostsPort } = await openWith(added, [thisMac({ kind: 'failed', message: 'no answer', detail: null })]);
    const title = within(dialog()!).getByRole('heading', { name: 'Set up this Mac' });
    const retry = within(dialog()!).getByRole('button', { name: 'Retry' });
    retry.focus();
    act(() => hostsPort.push(snapshot([thisMac({ kind: 'failed', message: 'still none', detail: null })], '2')));
    expect(document.activeElement).toBe(retry);
    act(() => hostsPort.push(snapshot([thisMac(connected)], '3')));
    expect(document.activeElement).toBe(title);
    const close = within(dialog()!).getByRole('button', { name: 'Close' });
    close.focus();
    act(() => hostsPort.push(snapshot([thisMac({ kind: 'connecting' })], '4')));
    expect(document.activeElement).toBe(close);
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(dialog()).toBeNull();
  });

  it('gives the focus to the title when a finding goes with its Copy', async () => {
    const { setup } = await openWith(planned('stop', [], [{ code: 'x', text: 'X', command: 'do x' }]));
    within(dialog()!).getByRole('button', { name: 'Copy this command' }).focus();
    say(setup, planned('stop', [], [{ code: 'y', text: 'Y', command: null }]));
    expect(document.activeElement).toBe(within(dialog()!).getByRole('heading', { name: 'Set up this Mac' }));
  });

  it('is ready only once the app is connected, then helps with agents and the first space', async () => {
    const added: SetupNow = { kind: 'added', name: 'studio', already: false, combine: COMBINE, found: [] };
    const { setup, hostsPort } = await openWith(running);
    say(setup, added);
    expect(shown()).toContain('isn’t connected yet. Connecting…');
    expect(shown()).not.toContain('is ready');
    expect(buttons()).toEqual(['Close']);
    act(() => hostsPort.push(snapshot([thisMac({ kind: 'connecting' })], '2')));
    expect(buttons()).toEqual(['Close']);
    act(() => hostsPort.push(snapshot([thisMac(connected)], '3')));
    expect(shown()).toContain('This Mac is ready. Its name in Combine is studio.');
    expect(shown()).toContain(`claude mcp add --scope user combine -- ${COMBINE} mcp`);
    expect(shown()).toContain('export PATH=/Users/me/.local/bin:"$PATH"');
    await press('New space…');
    expect(dialog()).toBeNull();
    const management = screen.getByRole('dialog');
    expect(management.textContent).toContain('New space');
    expect(management.contains(document.activeElement)).toBe(true);
  });

  it('says that a host which was there already doesn’t connect, with Retry', async () => {
    const message = 'no daemon answers';
    const { hostsPort } = await openWith(
      { kind: 'added', name: 'studio', already: true, combine: COMBINE, found: [] },
      [thisMac({ kind: 'failed', message, detail: null })],
    );
    expect(shown()).toContain(`This Mac was in Combine already, as studio, but isn’t connected yet. ${message}`);
    expect(shown()).not.toContain('claude mcp');
    expect(buttons()).toEqual(['Close', 'Retry', 'Look again']);
    await press('Retry');
    expect(hostsPort.retryCalls).toEqual(['studio']);
  });

  it('says that Combine is installed when only the host couldn’t be added', async () => {
    const { openUrl } = await openWith({ kind: 'not_added', why: 'hosts.json changed', combine: COMBINE, found: [] });
    expect(shown()).toContain('Combine is installed and runs on this Mac');
    expect(shown()).toContain('hosts.json changed');
    await press('Open the guide');
    expect(openUrl.urls).toEqual([`${GUIDE}#5-add-hosts`]);
  });

  const ends = (...states: StepState[]) => PLAN.steps.map((step, index) => ({ step, state: states[index] ?? 'not_started' }));

  it.each([
    ['herdr_core', ends('done', 'failed'), 'Combine’s programs are installed, but herdr-core couldn’t be.', 'What was done stays. Look again,'],
    ['start', ends('done', 'done', 'done', 'failed'), 'stopped at the start of the background service', 'What was done stays. Look again,'],
    ['programs', ends('may_still_run'), 'a part of it may still be running', 'What was done stays. Wait a few minutes, then look again,'],
    [null, ends('done', 'may_still_run'), 'a part of it may still be running', 'What was done stays. Wait a few minutes, then look again,'],
    [null, ends('done'), 'The setup stopped.', 'What was done stays. Look again,'],
  ] as const)('says where it stopped (%s), what every step came to, and what to do', async (step, steps, text, advice) => {
    const setup = new MemorySetupPort({
      kind: 'failed', during: 'run', step, steps: [...steps], log: ['last words'],
      found: [{ code: 'switched_off', text: 'Turn it on in Login Items & Extensions', command: null }],
    });
    await mount(setup);
    await press('Set up this Mac', document.body);
    // How it ended is shown, not looked at again.
    expect(setup.asked).toEqual([]);
    expect(shown()).toContain(text);
    expect(shown()).toContain('Turn it on in Login Items & Extensions');
    expect(shown()).toContain(advice);
    const words = { done: 'Done', failed: 'Failed', may_still_run: 'May still be running', not_started: 'Not started', running: 'Now' };
    expect([...document.querySelectorAll('.setup-step-state')].map((each) => each.textContent))
      .toEqual(steps.map(({ state }) => words[state]));
    expect(screen.getByRole('region', { name: 'Last messages' }).textContent).toBe('last words');
    await press('Look again');
    expect(setup.asked).toEqual(['look']);
  });

  it.each([
    ['looking failed', 'look', [], 'Combine couldn’t look at this Mac. Nothing was done.'],
    ['no step began', 'run', ends(), 'The setup stopped before its first step.'],
  ] as const)('doesn’t speak of what was done when %s', async (_, during, steps, text) => {
    await openWith({ kind: 'failed', during, step: null, steps: [...steps], found: [{ code: 'archive', text: 'The disk is full', command: null }], log: [] });
    expect(within(dialog()!).getByRole('status').textContent).toBe(text);
    expect(shown()).toContain('The disk is full');
    expect(shown()).not.toContain('What was done');
    expect([...document.querySelectorAll('.setup-step-state')].map((each) => each.textContent)).toEqual(steps.map(() => 'Not started'));
    expect(buttons()).toEqual(['Close', 'Look again', 'Open the guide']);
  });
});
