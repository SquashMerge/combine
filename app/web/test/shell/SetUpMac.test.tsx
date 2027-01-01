import { act, fireEvent, render, screen, within } from '@testing-library/react';
import type { ComponentProps } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../../src/shell/App';
import { DetailCommentStore } from '../../src/shell/useDetailComments';
import type { ConnectionState, HostView } from '../../src/model/hosts';
import type { Finding, PlanKind, SetupNow, SetupPlan, SetupStep, SetupTask, StepState } from '../../src/model/setup';
import { MemoryAboutPort } from '../support/memoryAboutPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryPluginManagementPort } from '../support/memoryPluginManagementPort';
import { MemoryPromptPort } from '../support/memoryPromptPort';
import { MemoryQuitPort } from '../support/memoryQuitPort';
import { MemorySetupPort, PLAN } from '../support/memorySetupPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

const GUIDE = 'https://github.com/SquashMerge/combine/blob/main/docs/install.md';
const COMBINE = '/Users/me/.local/bin/combine';
const connected: ConnectionState = { kind: 'connected' };
const thisMac = (state: ConnectionState): HostView => host('studio', HOST_A, state);

async function mount(setup: MemorySetupPort | null, hosts: HostView[] = [], about = new MemoryAboutPort(), more: Partial<AppProps> = {}) {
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
        {...more}
      />
    </>,
  );
  screen.getByRole('textbox', { name: 'typing here' }).focus();
  await act(async () => {});
  return { hostsPort, openUrl };
}

type AppProps = ComponentProps<typeof App>;
const TITLE = /^(Set up this Mac|Update this Mac|Remove Combine from this Mac)$/;
const dialog = () => screen.queryByRole('dialog', { name: TITLE });
const title = () => within(dialog()!).getByRole('heading', { level: 2 }).textContent;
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
async function openWith(finds: SetupNow, hosts: HostView[] = [], task: SetupTask = 'set_up', more: Partial<AppProps> = {}) {
  const setup = new MemorySetupPort();
  setup.finds = finds;
  setup.task = task;
  const ports = await mount(setup, hosts, undefined, more);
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
    expect(buttons()).toEqual(['Close', 'How your agents use Combine', 'Remove from this Mac…']);
    await press('How your agents use Combine');
    expect(openUrl.urls).toEqual([`${GUIDE}#register-the-mcp-server`]);
  });

  it('older_daemon: another version stops, with the guide’s part on upgrading, and nothing is run', async () => {
    const text = 'protocol version mismatch: client 32, daemon 29';
    const { setup, openUrl } = await openWith(planned('other_protocol', [], [{ code: 'other_protocol', text, command: null }]));
    expect(shown()).toContain('in another version than this app');
    expect(shown()).toContain(text);
    expect(buttons()).toEqual(['Close', 'Look again', 'Open the guide', 'Remove from this Mac…']);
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
    expect(shown()).toContain('This was found.');
    const more = kind === 'silent' || code === 'switched_off' ? ['Remove from this Mac…'] : [];
    expect(buttons()).toEqual(['Close', 'Copy this command', 'Look again', 'Open the guide', ...more]);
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

describe('an update of this Mac', () => {
  const UPDATE: SetupPlan = {
    ...PLAN, plan: 'update', installed: '0.3.0', steps: ['replace', 'restart', 'host'], entries: ['studio'], herdrCore: { path: '/opt/hc', version: '0.1.25' },
  };
  const update = (plan: Partial<SetupPlan> = {}): SetupNow => ({ kind: 'planned', changed: false, plan: { ...UPDATE, ...plan } });
  const old = (): HostView => ({
    ...thisMac({ kind: 'failed', message: 'protocol version mismatch: client 34, daemon 33', detail: null }), thisMac: true, combine: 'older',
  });

  it('says that it adds this Mac only if it isn’t in the list', async () => {
    const { setup } = await openWith(update({ entries: [] }), [old()], 'update');
    expect(shown()).toContain('Add this Mac to Combine, in /cfg/hosts.json.');
    say(setup, update());
    expect(shown()).not.toContain('Add this Mac to Combine');
  });

  it('opens from the rail, says what it does and what it means, and runs that plan', async () => {
    const setup = new MemorySetupPort();
    setup.finds = update();
    setup.task = 'update';
    const about = new MemoryAboutPort({ noticeDue: true });
    await mount(setup, [old()], about);
    await press('Update this Mac…', screen.getByRole('navigation', { name: 'Spaces' }));
    expect(title()).toBe('Update this Mac');
    expect(document.activeElement).toBe(within(dialog()!).getByRole('heading', { name: 'Update this Mac' }));
    expect(shown()).toContain('Combine on this Mac is 0.3.0. This app brings 0.4.0.');
    expect(within(dialog()!).getAllByRole('listitem').map((item) => item.textContent).slice(1))
      .toEqual(['Restart the background service.', 'Connect this Mac again.']);
    expect(shown()).toContain('in the herdr-core you have (0.1.25)');
    expect(shown()).toContain('lose the Combine tools until you restart them');
    expect(shown()).toContain('You can’t go back to 0.3.0.');
    expect(shown()).not.toContain('License');
    expect(buttons()).toEqual(['Close', 'Update this Mac', 'Remove from this Mac…']);
    await press('Update this Mac');
    expect(setup.asked).toEqual(['look', 'run plan-1']);
    // This page doesn't show the license.
    expect(screen.queryByRole('region', { name: 'Combine’s license' })).not.toBeNull();
  });

  it('up_to_date: has nothing to do, and offers the removal', async () => {
    await openWith(update({ plan: 'up_to_date', installed: '0.4.0', steps: [] }), [thisMac(connected)], 'update');
    expect(title()).toBe('Set up this Mac');
    expect(shown()).toContain('This Mac is set up. Combine here is 0.4.0, as this app.');
    expect(buttons()).toEqual(['Close', 'How your agents use Combine', 'Remove from this Mac…']);
  });

  it.each([
    ['0.5.0', 'Combine on this Mac is 0.5.0, newer than this app (0.4.0).'],
    // The number is of the older of its two programs.
    ['0.3.0', 'Combine on this Mac is newer than this app (0.4.0).'],
    [null, 'Combine on this Mac is newer than this app (0.4.0).'],
  ])('newer_here (%s): has the way to the newer app', async (installed, text) => {
    const { setup, openUrl } = await openWith(update({ plan: 'newer', installed, steps: [] }), [thisMac(connected)], 'update');
    expect(title()).toBe('Update this Mac');
    expect(shown()).toContain(text);
    expect(buttons()).toEqual(['Close', 'Get the newer app', 'Remove from this Mac…']);
    await press('Get the newer app');
    expect(openUrl.urls).toEqual(['https://github.com/SquashMerge/combine/releases']);
    expect(setup.asked).toEqual(['look']);
  });

  it.each([
    [{ plan: 'finish_update', steps: ['restart'] }, 'An update of this Mac to 0.4.0 began and didn’t get to its end.', 'Finish the update'],
    [{ installed: '0.4.0', steps: ['restart'] }, 'Combine’s programs on this Mac are 0.4.0, but an older one still runs.', 'Update this Mac'],
  ] as const)('says what is left to do', async (plan, text, label) => {
    const { setup } = await openWith(update({ ...plan, steps: [...plan.steps] }), [old()], 'update');
    expect(shown()).toContain(text);
    expect(shown().includes('You can’t go back')).toBe('plan' in plan);
    await press(label);
    expect(setup.asked).toEqual(['look', 'run plan-1']);
  });

  it('says where it stopped, with the reason, and that the setup’s words are not its own', async () => {
    const { setup, openUrl } = await openWith({ kind: 'running', plan: UPDATE, steps: [{ step: 'replace', state: 'running' }], output: [] }, [old()], 'update');
    expect(within(dialog()!).getByRole('status').textContent).toBe('Updating this Mac: step 1 of 3');
    expect(shown()).toContain('If you quit Combine, open this window again afterwards: it shows what is left to do.');
    say(setup, {
      kind: 'failed', during: 'run', step: 'restart', log: [], entries: ['studio'],
      steps: [{ step: 'replace', state: 'done' }, { step: 'restart', state: 'failed' }, { step: 'host', state: 'not_started' }],
      found: [{ code: 'failed', text: 'The new daemon doesn’t answer yet', command: null }],
    });
    expect(title()).toBe('Update this Mac');
    expect(shown()).toContain('The new programs are in place, but the update stopped at the restart');
    expect(shown()).toContain('The new daemon doesn’t answer yet.');
    expect(shown()).toContain('Connect this Mac again.');
    await press('Open the guide');
    expect(openUrl.urls).toEqual([`${GUIDE}#upgrading`]);
  });

  it('is updated only once the app is connected, then has the way to the plugins', async () => {
    const done: SetupNow = { kind: 'updated', name: 'studio', version: '0.4.0', found: [] };
    const plugins = new MemoryPluginManagementPort();
    const { hostsPort } = await openWith(done, [thisMac({ kind: 'connecting' })], 'update', { pluginManagementPort: plugins });
    expect(shown()).toContain('The new version runs on this Mac, but it isn’t connected yet. Connecting…');
    expect(buttons()).toEqual(['Close']);
    act(() => hostsPort.push(snapshot([thisMac(connected)], '2')));
    expect(shown()).toContain('This Mac is updated to 0.4.0.');
    expect(shown()).toContain('get the Combine tools back when you restart them');
    expect(buttons()).toEqual(['Close', 'Plugins…', 'Remove from this Mac…']);
    await press('Plugins…');
    expect(dialog()).toBeNull();
    expect(screen.getByRole('dialog').textContent).toContain('Plugins');
  });
});

describe('a removal', () => {
  const REMOVAL: SetupPlan = {
    ...PLAN, plan: 'remove', installed: '0.4.0', herdrCore: null, steps: ['host', 'remove_service', 'remove_programs'], entries: ['studio', 'home'],
  };
  const removal = (plan: Partial<SetupPlan> = {}): SetupNow => ({ kind: 'planned', changed: false, plan: { ...REMOVAL, ...plan } });
  const removed = (...found: Finding[]): SetupNow => ({ kind: 'removed', entries: ['studio'], found });
  const RED = 'Remove Combine from this Mac';

  it('shows first what goes and what stays, with the focus on the title, and has a way back', async () => {
    const { setup } = await openWith({ kind: 'is_set_up' }, [thisMac(connected)]);
    within(dialog()!).getByRole('button', { name: 'Remove from this Mac…' }).focus();
    setup.finds = removal();
    await press('Remove from this Mac…');
    expect(setup.asked).toEqual(['look', 'look removal']);
    expect(title()).toBe(RED);
    expect(document.activeElement).toBe(within(dialog()!).getByRole('heading', { name: RED }));
    const items = within(dialog()!).getAllByRole('listitem').map((item) => item.textContent);
    expect(items[0]).toBe('Take “studio” and “home” out of this app’s list.');
    expect(items[2]).toContain('the note that tells phone apps where Combine is, ~/.config/combine/client.json');
    expect(items).toHaveLength(7);
    expect(shown()).toContain('It leaves as they are');
    expect(within(dialog()!).getByRole('button', { name: RED }).className).toBe('button-danger');
    expect(buttons()).toEqual(['Close', RED, 'Back']);
    setup.finds = { kind: 'is_set_up' };
    await press('Back');
    expect(title()).toBe('Set up this Mac');
    setup.finds = removal();
    await press('Remove from this Mac…');
    await press(RED);
    expect(setup.asked).toEqual(['look', 'look removal', 'look', 'look removal', 'run plan-1']);
  });

  it('names the comments on this Mac that weren’t sent', async () => {
    const unsentOn = vi.spyOn(DetailCommentStore.prototype, 'unsentOn').mockReturnValue(3);
    const other = host('builder', HOST_B, connected);
    const { setup } = await openWith({ kind: 'is_set_up' }, [thisMac(connected), other], 'set_up', {
      panelPort: new MemoryPanelPort(), promptPort: new MemoryPromptPort(),
    });
    setup.finds = removal();
    await press('Remove from this Mac…');
    expect(unsentOn).toHaveBeenLastCalledWith([HOST_A]);
    expect(shown()).toContain('You have 3 unsent comments on this Mac. Send them first: once Combine is removed you can’t.');
    unsentOn.mockReturnValue(0);
    say(setup, removal());
    expect(shown()).not.toContain('unsent');
  });

  it('has nothing to press where it can’t remove or nothing is there, and looks again for a removal', async () => {
    const { setup, openUrl } = await openWith({ kind: 'is_set_up' }, [thisMac(connected)]);
    setup.finds = removal({ plan: 'stop', steps: [], entries: [], found: [{ code: 'not_ours', text: 'combine isn’t a release’s', command: null }] });
    await press('Remove from this Mac…');
    expect(shown()).toContain('Combine can’t remove itself from this Mac as things are, so it changes nothing.');
    expect(shown()).toContain('combine isn’t a release’s.');
    expect(buttons()).toEqual(['Close', 'Look again', 'Open the guide', 'Back']);
    await press('Open the guide');
    expect(openUrl.urls).toEqual([`${GUIDE}#remove-combine-from-a-mac`]);
    setup.finds = removal({ plan: 'not_installed', steps: [], entries: [], found: [{ code: 'still_listed', text: 'It is still listed', command: null }] });
    await press('Look again');
    expect(setup.asked).toEqual(['look', 'look removal', 'look removal']);
    expect(shown()).toContain('Combine isn’t installed on this Mac.');
    expect(shown()).toContain('It is still listed.');
  });

  it.each([
    ['nothing began', null, ['not_started', 'not_started', 'not_started'], 'The removal stopped before its first step.', false],
    ['the list refused', 'host', ['failed', 'not_started', 'not_started'], 'couldn’t be taken out of this app’s list, so nothing was removed.', false],
    ['the service stayed', 'remove_service', ['done', 'failed', 'not_started'], 'The background service couldn’t be removed.', true],
  ] as const)('says where it stopped: %s', async (_, step, states, text, isOut) => {
    const { setup } = await openWith({ kind: 'is_set_up' }, [thisMac(connected)]);
    setup.finds = removal();
    await press('Remove from this Mac…');
    say(setup, {
      kind: 'failed', during: 'run', step, log: [], steps: REMOVAL.steps.map((each, index) => ({ step: each, state: states[index]! })),
      found: [{ code: 'hosts_file', text: 'hosts.json changed', command: null }],
    });
    expect(shown()).toContain(text);
    expect(shown()).toContain('hosts.json changed.');
    expect(shown().includes('Combine is still on it')).toBe(isOut);
    await press('Look again');
    expect(setup.asked.at(-1)).toBe('look removal');
  });

  /** The plan had no step of the list, and an entry came meanwhile. */
  it('shows a refusal at a step that the plan didn’t have', async () => {
    const { setup } = await openWith({ kind: 'is_set_up' }, [thisMac(connected)]);
    setup.finds = removal({ steps: ['remove_service', 'remove_programs'], entries: [] });
    await press('Remove from this Mac…');
    say(setup, {
      kind: 'failed', during: 'run', step: 'host', log: [],
      steps: [{ step: 'remove_service', state: 'not_started' }, { step: 'remove_programs', state: 'not_started' }],
      found: [{ code: 'hosts_file', text: 'this Mac’s entries in hosts.json changed meanwhile', command: null }],
    });
    expect(shown()).toContain('The removal stopped before its first step.');
    expect(shown()).toContain('changed meanwhile.');
    expect(shown()).not.toContain('What was done');
  });

  it('way_back: leaves the rest to the user, and can set this Mac up again', async () => {
    const quit = new MemoryQuitPort();
    const { setup, openUrl } = await openWith({ kind: 'is_set_up' }, [thisMac(connected)], 'set_up', { quitPort: quit });
    setup.finds = removal();
    await press('Remove from this Mac…');
    say(setup, removed());
    expect(shown()).toContain('Combine is removed from this Mac.');
    for (const text of ['claude mcp remove --scope user combine', 'opencode.json', '~/.zprofile', 'to the Trash', '“studio” goes from the list']) {
      expect(shown()).toContain(text);
    }
    await press('How to delete your data');
    expect(openUrl.urls).toEqual([`${GUIDE}#delete-your-data-too`]);
    await press('Quit Combine');
    expect(quit.quits).toBe(1);
    setup.finds = { kind: 'planned', plan: PLAN, changed: false };
    await press('Set up this Mac again…');
    expect(setup.asked.at(-1)).toBe('look');
    expect(title()).toBe('Set up this Mac');
  });

  it('way_back: with settings of its own this Mac is set up only by hand', async () => {
    const { setup, openUrl } = await openWith({ kind: 'is_set_up' }, [thisMac(connected)]);
    setup.finds = removal();
    await press('Remove from this Mac…');
    say(setup, removed({ code: 'daemon_config', text: 'daemon.json stays', command: null }));
    expect(shown()).toContain('daemon.json stays.');
    expect(buttons()).not.toContain('Set up this Mac again…');
    await press('How to set it up by hand');
    expect(openUrl.urls).toEqual([`${GUIDE}#1-install-combined-and-combine`]);
  });
});
