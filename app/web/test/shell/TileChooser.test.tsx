import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { SpaceKey } from '../../src/model/space';
import type { TemplateList } from '../../src/model/spawn';
import {
  ALREADY_OPEN,
  type DescribeOption,
  type ExistingTerminalRow,
  describeOption,
  describeRequest,
} from '../../src/model/tileChooser';
import { type ActionSession, TerminalActionError } from '../../src/model/terminalActions';
import { TileChooser } from '../../src/shell/TileChooser';
import { MemoryPromptPort } from '../support/memoryPromptPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { focusAsAPressDoes } from '../support/focusAsAPressDoes';
import { agent, terminal } from '../support/snapshots';

const HOST = 'host-1' as HostId;
const SPACE: SpaceKey = { hostId: HOST, path: '/work' };
const SESSION: ActionSession = { connectionNumber: '3' as DecimalU64, instance: 'core-1' };
const AGENT = {
  id: 'hc:agent' as TermId,
  name: 'claude',
  command: 'claude',
  state: 'running' as const,
  agent: null,
  subscribed: null,
  promptRefusal: null,
};
const ENABLED: DescribeOption = { enabled: true, agent: AGENT, session: SESSION, label: 'claude' };

const templates = (): TemplateList => ({
  space: '/work',
  templates: [
    {
      panel: 'claude',
      title: 'Claude',
      slot: 'claude',
      argv: ['claude'],
      env: {} as never,
      cwd: '',
      hash: 'h1',
    },
  ],
  skipped: [{ panel: 'broken', reason: 'bad manifest' }],
  error: 'one file unreadable',
});

interface Over {
  spawnPort?: MemorySpawnPort | null;
  promptPort?: MemoryPromptPort | null;
  describe?: DescribeOption;
  keyHeld?: boolean;
  waiting?: boolean;
  existing?: ExistingTerminalRow[];
  /** What the caller's pin answers: true when it placed the terminal. */
  pins?: boolean;
}

function mount(over: Over = {}) {
  const spawnPort = over.spawnPort === null ? undefined : (over.spawnPort ?? new MemorySpawnPort());
  const promptPort = over.promptPort === null ? undefined : (over.promptPort ?? new MemoryPromptPort());
  const describeNow = vi.fn(() => over.describe ?? ENABLED);
  const handlers = {
    onPlugin: vi.fn(),
    onSpawned: vi.fn(),
    onPickExisting: vi.fn((_terminal: TermId, beforePin: () => void) => {
      if (over.pins === false) return false;
      beforePin();
      return true;
    }),
    onSent: vi.fn(),
    onClose: vi.fn(),
  };
  const chooser = (latest: DescribeOption) => (
    <TileChooser
      hostId={HOST}
      space={SPACE}
      tile="t1"
      connected
      spawnPort={spawnPort}
      promptPort={promptPort}
      describeNow={describeNow}
      describeLatest={latest}
      keyHeld={over.keyHeld ?? false}
      waiting={over.waiting ?? false}
      left={false}
      onLeft={vi.fn()}
      existing={over.existing ?? []}
      {...handlers}
    />
  );
  const { rerender } = render(chooser(over.describe ?? ENABLED));
  /** A new snapshot: the option as it stands now, both at Send and as the newest option. */
  const live = (option: DescribeOption) => {
    describeNow.mockReturnValue(option);
    rerender(chooser({ ...option }));
  };
  return { spawnPort, promptPort, describeNow, live, ...handlers };
}

const option = (key: string) => document.querySelector<HTMLElement>(`[data-chooser-option="${key}"]`) as HTMLElement;
const button = (name: string) => screen.getByRole('button', { name });
const isDisabled = (el: HTMLElement) => el.getAttribute('aria-disabled') === 'true';

async function toDescribe(over: Over = {}) {
  const view = mount(over);
  fireEvent.click(option('describe'), { detail: 1 });
  return view;
}

function type(value: string) {
  fireEvent.change(screen.getByRole('textbox', { name: 'Describe the panel you want' }), {
    target: { value },
  });
}

afterEach(() => {
  cleanup();
  document.body.innerHTML = '';
});

describe('TileChooser choices', () => {
  it('shows_the_three_options_with_their_details_and_focuses_the_first', () => {
    mount();
    const dialog = screen.getByRole('dialog', { name: 'Add to this tile' });
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    expect(option('herdr').textContent).toBe("Herdr terminalA shell or an agent from this space's templates");
    expect(option('plugin').textContent).toBe('PluginA built-in panel or one from an installed plugin');
    expect(option('describe').textContent).toBe('Describe…Ask claude to build it');
    expect(document.activeElement).toBe(option('herdr'));
  });

  it('a_disabled_option_shows_its_reason_stays_focusable_and_does_nothing', () => {
    const { onPlugin, spawnPort } = mount({
      spawnPort: null,
      describe: { enabled: false, reason: 'No agent terminal in this space' },
    });
    const reasons: Record<string, string> = {
      herdr: "Terminals can't be started here",
      describe: 'No agent terminal in this space',
    };
    for (const [key, reason] of Object.entries(reasons)) {
      const el = option(key);
      expect(isDisabled(el)).toBe(true);
      const note = document.getElementById(el.getAttribute('aria-describedby') ?? '');
      expect(note?.textContent).toBe(reason);
      expect(note?.className).toBe('panel-picker-reason');
      el.focus();
      expect(document.activeElement).toBe(el);
      fireEvent.click(el);
    }
    expect(onPlugin).not.toHaveBeenCalled();
    expect(spawnPort).toBeUndefined();
    expect(screen.getByRole('dialog').textContent).toContain('Add to this tile');
    expect(screen.queryByRole('textbox')).toBeNull();
    expect(document.activeElement).toBe(option('describe'));
  });

  it("shows why Describe can't reach the agent", () => {
    const reason = "Combine can't type a prompt into Codex yet. Describe works with Claude Code.";
    const codex = terminal('hc:codex', 'codex', 'codex', 'running', agent('idle'), null, reason);
    mount({ describe: describeOption(true, [codex], { terminal: codex, session: SESSION }, 'mac', 1) });
    const el = option('describe');
    expect(isDisabled(el)).toBe(true);
    expect(document.getElementById(el.getAttribute('aria-describedby') ?? '')?.textContent).toBe(reason);
    fireEvent.click(el);
    expect(screen.queryByRole('textbox')).toBeNull();
  });

  it('the_plugin_option_is_enabled_with_no_plugins', () => {
    mount({ spawnPort: null, promptPort: null });
    expect(isDisabled(option('plugin'))).toBe(false);
    expect(document.activeElement).toBe(option('plugin'));
  });

  it('the_chooser_names_the_receiving_agent', async () => {
    await toDescribe({ describe: { ...ENABLED, label: 'claude on Laptop' } });
    expect(screen.getByText('Sends to claude on Laptop')).toBeTruthy();
    cleanup();
    mount({ describe: { ...ENABLED, label: 'claude on Laptop' } });
    expect(option('describe').textContent).toContain('Ask claude on Laptop to build it');
  });

  it('plugin_calls_on_plugin_with_the_opener_and_nothing_else', () => {
    const outside = document.createElement('button');
    document.body.append(outside);
    outside.focus();
    const view = mount();
    fireEvent.click(option('plugin'), { detail: 1 });
    expect(view.onPlugin).toHaveBeenCalledWith(false, outside);
    fireEvent.click(option('plugin'), { detail: 0 });
    expect(view.onPlugin).toHaveBeenLastCalledWith(true, outside);
    expect(view.onClose).not.toHaveBeenCalled();
    expect(view.onSpawned).not.toHaveBeenCalled();
  });

  it('arrow_keys_move_between_options_and_tab_stays_in_the_dialog', () => {
    mount();
    const dialog = screen.getByRole('dialog');
    fireEvent.keyDown(dialog, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(option('plugin'));
    fireEvent.keyDown(dialog, { key: 'ArrowUp' });
    fireEvent.keyDown(dialog, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(option('describe'));
    button('Cancel').focus();
    fireEvent.keyDown(dialog, { key: 'Tab' });
    expect(document.activeElement).toBe(option('herdr'));
  });

  it('escape_cancel_and_the_backdrop_close_and_return_the_focus_to_the_opener', () => {
    const outside = document.createElement('button');
    document.body.append(outside);
    outside.focus();
    const view = mount();
    expect(document.activeElement).toBe(option('herdr'));
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(view.onClose).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(outside);
    fireEvent.click(button('Cancel'));
    fireEvent.click(document.querySelector('.confirm-backdrop') as HTMLElement);
    expect(view.onClose).toHaveBeenCalledTimes(3);
  });

  it('a_key_held_from_the_opening_gesture_does_not_pick_until_it_is_released', () => {
    const view = mount({ keyHeld: true });
    fireEvent.click(option('plugin'), { detail: 0 });
    expect(view.onPlugin).not.toHaveBeenCalled();
    fireEvent.keyUp(document, { key: 'Enter' });
    fireEvent.click(option('plugin'), { detail: 0 });
    expect(view.onPlugin).toHaveBeenCalledTimes(1);
  });

  it('an_auto_repeated_enter_on_an_option_is_refused', () => {
    mount();
    const notPrevented = fireEvent.keyDown(option('plugin'), { key: 'Enter', repeat: true });
    expect(notPrevented).toBe(false);
  });
});

describe('TileChooser Herdr step', () => {
  function pageWithPlus() {
    const holder = document.createElement('div');
    holder.setAttribute('data-tile-id', 't1');
    const plus = document.createElement('button');
    plus.className = 'tile-add';
    holder.append(plus);
    document.body.append(holder);
    return plus;
  }

  it('herdr_shows_skipped_errors_and_refusals_and_cannot_close_while_starting', async () => {
    const plus = pageWithPlus();
    const spawnPort = new MemorySpawnPort();
    spawnPort.setList(templates());
    spawnPort.deferSpawn();
    const view = mount({ spawnPort });
    fireEvent.click(option('herdr'));
    await act(async () => {});
    expect(spawnPort.listCalls()).toHaveLength(1);
    expect(document.activeElement).toBe(option('shell'));
    expect(option('template:claude').textContent).toContain('Claude');
    expect(screen.getByText('bad manifest', { exact: false }).className).toBe('panel-picker-reason');
    expect(screen.getByText('one file unreadable')).toBeTruthy();

    fireEvent.click(option('shell'));
    expect(spawnPort.spawnCalls()).toHaveLength(1);
    expect(option('shell').textContent).toContain('Starting…');
    expect(isDisabled(option('template:claude'))).toBe(true);
    fireEvent.click(option('template:claude'));
    expect(spawnPort.spawnCalls()).toHaveLength(1);
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    fireEvent.click(button('Cancel'));
    fireEvent.click(button('Back'));
    fireEvent.click(document.querySelector('.confirm-backdrop') as HTMLElement);
    expect(view.onClose).not.toHaveBeenCalled();
    expect(option('shell')).toBeTruthy();

    await act(async () => {
      spawnPort.rejectSpawn('no room');
    });
    expect(screen.getByText("Couldn't add the terminal: no room")).toBeTruthy();
    expect(isDisabled(option('shell'))).toBe(false);

    fireEvent.click(option('shell'));
    await act(async () => {
      spawnPort.resolveSpawn('hc:t9' as TermId);
    });
    expect(view.onSpawned).toHaveBeenCalledWith('hc:t9', null, true);
    expect(document.activeElement).toBe(plus);
  });

  it('is_disabled_while_the_new_tile_is_awaited', async () => {
    const spawnPort = new MemorySpawnPort();
    const view = mount({ spawnPort, waiting: true });
    fireEvent.click(option('herdr'));
    await act(async () => {});
    expect(screen.getByText('Waiting for the new tile…')).toBeTruthy();
    expect(isDisabled(option('shell'))).toBe(true);
    fireEvent.click(option('shell'));
    expect(spawnPort.spawnCalls()).toHaveLength(0);
    expect(view.onSpawned).not.toHaveBeenCalled();
  });

  it('back_returns_to_the_choices_with_the_focus_on_herdr', async () => {
    mount();
    fireEvent.click(option('herdr'));
    await act(async () => {});
    fireEvent.click(button('Back'));
    expect(document.activeElement).toBe(option('herdr'));
  });

  const SHELL_T = { ...AGENT, id: 'hc:t2' as TermId, name: 'zsh', command: 'zsh -l', state: 'idle' as const };
  const EXISTING: ExistingTerminalRow[] = [
    { terminal: AGENT, reason: ALREADY_OPEN },
    { terminal: SHELL_T, reason: null },
  ];

  it('lists_existing_terminals_first_with_state_and_command_and_marks_open_ones', async () => {
    const view = mount({ existing: EXISTING });
    fireEvent.click(option('herdr'));
    await act(async () => {});
    const group = screen.getByRole('group', { name: 'Existing terminals' });
    const rows = [...group.querySelectorAll<HTMLElement>('[data-chooser-option]')];
    expect(rows.map((row) => row.dataset.chooserOption)).toEqual(['terminal:hc:agent', 'terminal:hc:t2']);
    expect(rows[1]?.textContent).toContain('zsh');
    expect(rows[1]?.textContent).toContain('(idle)');
    expect(rows[1]?.textContent).toContain('zsh -l');
    // The open one is marked, stays focusable and does nothing; the focus starts on the first pickable row.
    expect(isDisabled(option('terminal:hc:agent'))).toBe(true);
    expect(screen.getByText(ALREADY_OPEN).id).toBe(option('terminal:hc:agent').getAttribute('aria-describedby'));
    expect(document.activeElement).toBe(option('terminal:hc:t2'));
    fireEvent.click(option('terminal:hc:agent'));
    expect(view.onPickExisting).not.toHaveBeenCalled();
    // The new-terminal items follow them.
    const all = [...document.querySelectorAll<HTMLElement>('[data-chooser-option]')].map((el) => el.dataset.chooserOption);
    expect(all.indexOf('shell')).toBe(2);
  });

  it('with_no_existing_terminals_the_focus_starts_on_shell', async () => {
    mount();
    fireEvent.click(option('herdr'));
    await act(async () => {});
    expect(screen.queryByRole('group', { name: 'Existing terminals' })).toBeNull();
    expect(document.activeElement).toBe(option('shell'));
  });

  it('arrow_keys_reach_the_existing_rows_and_the_new_terminal_items', async () => {
    mount({ existing: EXISTING });
    fireEvent.click(option('herdr'));
    await act(async () => {});
    const dialog = screen.getByRole('dialog');
    fireEvent.keyDown(dialog, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(option('terminal:hc:agent'));
    fireEvent.keyDown(dialog, { key: 'ArrowDown' });
    fireEvent.keyDown(dialog, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(option('shell'));
  });

  it('a_pick_hands_the_terminal_to_the_caller_and_moves_the_focus_to_the_plus', async () => {
    const plus = pageWithPlus();
    const spawnPort = new MemorySpawnPort();
    const view = mount({ existing: EXISTING, spawnPort });
    fireEvent.click(option('herdr'));
    await act(async () => {});
    fireEvent.click(option('terminal:hc:t2'), { detail: 1 });
    expect(view.onPickExisting).toHaveBeenCalledWith('hc:t2', expect.any(Function));
    expect(spawnPort.spawnCalls()).toHaveLength(0);
    expect(document.activeElement).toBe(plus);
  });

  it('a_pick_the_caller_refuses_keeps_the_chooser_and_the_focus', async () => {
    pageWithPlus();
    const view = mount({ existing: EXISTING, pins: false });
    fireEvent.click(option('herdr'));
    await act(async () => {});
    fireEvent.click(option('terminal:hc:t2'), { detail: 1 });
    expect(view.onPickExisting).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(option('terminal:hc:t2'));
  });

  it('existing_rows_are_disabled_while_the_new_tile_is_awaited_or_a_key_is_held', async () => {
    const view = mount({ existing: EXISTING, waiting: true });
    fireEvent.click(option('herdr'));
    await act(async () => {});
    expect(isDisabled(option('terminal:hc:t2'))).toBe(true);
    fireEvent.click(option('terminal:hc:t2'), { detail: 1 });
    expect(view.onPickExisting).not.toHaveBeenCalled();
    cleanup();
    const held = mount({ existing: EXISTING, keyHeld: true });
    fireEvent.click(option('herdr'), { detail: 1 });
    await act(async () => {});
    fireEvent.click(option('terminal:hc:t2'), { detail: 0 });
    expect(held.onPickExisting).not.toHaveBeenCalled();
  });

  it('a_spawn_never_moves_the_focus_into_a_terminal', async () => {
    const terminal = document.createElement('div');
    terminal.tabIndex = 0;
    document.body.append(terminal);
    const view = mount();
    fireEvent.click(option('herdr'));
    await act(async () => {});
    terminal.focus();
    fireEvent.click(option('shell'));
    await act(async () => {});
    expect(view.onSpawned).toHaveBeenCalled();
    expect(document.activeElement).toBe(terminal);
  });
});

describe('TileChooser Describe step', () => {
  it('describe_shows_a_text_box_with_a_4000_counter', async () => {
    await toDescribe({ waiting: true });
    const box = screen.getByRole('textbox', { name: 'Describe the panel you want' }) as HTMLTextAreaElement;
    expect(box.maxLength).toBe(4000);
    expect(document.activeElement).toBe(box);
    expect(screen.getByText('0 / 4000')).toBeTruthy();
    type('a chart');
    expect(screen.getByText('7 / 4000')).toBeTruthy();
    expect(screen.getByText('Waiting for the new tile…')).toBeTruthy();
    expect(screen.getByText('Sends to claude')).toBeTruthy();
    expect(button('Back')).toBeTruthy();
    expect(button('Send').className).not.toContain('button-primary');
    expect(isDisabled(button('Send'))).toBe(true);
    expect(button('Cancel')).toBeTruthy();
  });

  it('ignores_an_auto_repeated_enter_until_the_first_non_repeat_keydown', async () => {
    await toDescribe({ keyHeld: true });
    const box = screen.getByRole('textbox');
    expect(fireEvent.keyDown(box, { key: 'Enter', repeat: true })).toBe(false);
    expect(fireEvent.keyDown(box, { key: 'a' })).toBe(true);
    expect(fireEvent.keyDown(box, { key: 'Enter', repeat: true })).toBe(true);
  });

  it('a_repeated_enter_that_chose_describe_by_keyboard_is_ignored_until_a_non_repeat_key', async () => {
    mount();
    fireEvent.click(option('describe'), { detail: 0 });
    const box = screen.getByRole('textbox');
    expect(fireEvent.keyDown(box, { key: 'Enter', repeat: true })).toBe(false);
    expect(fireEvent.keyDown(box, { key: 'a' })).toBe(true);
    expect(fireEvent.keyDown(box, { key: 'Enter', repeat: true })).toBe(true);
  });

  it('send_is_disabled_for_blank_text_and_back_returns_to_describe', async () => {
    await toDescribe();
    expect(isDisabled(button('Send'))).toBe(true);
    type('   ');
    expect(isDisabled(button('Send'))).toBe(true);
    type('x');
    expect(isDisabled(button('Send'))).toBe(false);
    fireEvent.click(button('Back'));
    expect(document.activeElement).toBe(option('describe'));
  });

  it('sent_sends_the_request_for_the_tile_and_closes_with_the_focus_on_the_plus', async () => {
    const holder = document.createElement('div');
    holder.setAttribute('data-tile-id', 't1');
    const plus = document.createElement('button');
    plus.className = 'tile-add';
    holder.append(plus);
    document.body.append(holder);
    const view = await toDescribe();
    type('a chart');
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(view.promptPort?.calls).toEqual([
      { hostId: HOST, terminal: 'hc:agent', text: describeRequest('t1', 'a chart'), expected: SESSION },
    ]);
    expect(view.describeNow).toHaveBeenCalledTimes(2);
    expect(view.onSent).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(plus);
  });

  it('while_a_request_is_out_the_text_is_read_only_and_nothing_closes', async () => {
    const promptPort = new MemoryPromptPort();
    promptPort.defer();
    const view = await toDescribe({ promptPort });
    type('a chart');
    fireEvent.click(button('Send'));
    expect(button('Sending…')).toBeTruthy();
    expect((screen.getByRole('textbox') as HTMLTextAreaElement).readOnly).toBe(true);
    fireEvent.click(button('Sending…'));
    fireEvent.click(button('Cancel'));
    fireEvent.click(button('Back'));
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    fireEvent.click(document.querySelector('.confirm-backdrop') as HTMLElement);
    expect(view.onClose).not.toHaveBeenCalled();
    expect(promptPort.calls).toHaveLength(1);
    await act(async () => promptPort.resolve('sent'));
    expect(view.onSent).toHaveBeenCalledTimes(1);
  });

  it('held_stays_open_with_the_text_kept_and_says_so', async () => {
    const promptPort = new MemoryPromptPort();
    promptPort.setOutcome('held');
    const view = await toDescribe({ promptPort });
    type('a chart');
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe("claude is waiting on something; try again when it's idle.");
    expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('a chart');
    expect(isDisabled(button('Send'))).toBe(false);
    expect(view.onSent).not.toHaveBeenCalled();
    expect(view.onClose).not.toHaveBeenCalled();
  });

  it('unsubmitted_stays_open_with_the_text_kept_and_never_says_sent', async () => {
    const promptPort = new MemoryPromptPort();
    promptPort.setOutcome('unsubmitted');
    const view = await toDescribe({ promptPort });
    type('a chart');
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe(
      "Typed into claude, but no start was seen. It may still have arrived: look at its terminal.",
    );
    expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('a chart');
    expect(isDisabled(button('Send'))).toBe(false);
    expect(promptPort.calls).toHaveLength(1);
    expect(view.onSent).not.toHaveBeenCalled();
    expect(view.onClose).not.toHaveBeenCalled();
  });

  it('a_request_with_no_start_seen_is_sent_again_only_after_a_question', async () => {
    const promptPort = new MemoryPromptPort();
    promptPort.setOutcome('unsubmitted');
    const view = await toDescribe({ promptPort });
    type('a chart');
    fireEvent.click(button('Send'));
    await act(async () => {});
    const question = 'Send it again? claude may already have the last one: look there first.';
    // An edit doesn't take the question away, and a double-click doesn't answer it.
    type('a chart of it');
    fireEvent.click(button('Send'), { detail: 1 });
    expect(screen.getByRole('alert').textContent).toBe(question);
    fireEvent.click(button('Send again'), { detail: 2 });
    await act(async () => {});
    expect(promptPort.calls).toHaveLength(1);
    // Held back this time, so the first one is still in doubt.
    promptPort.setOutcome('held');
    fireEvent.click(button('Send again'), { detail: 1 });
    await act(async () => {});
    expect(promptPort.calls).toHaveLength(2);
    fireEvent.click(button('Send'), { detail: 1 });
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe(question);
    expect(promptPort.calls).toHaveLength(2);
    promptPort.setOutcome('sent');
    fireEvent.click(button('Send again'), { detail: 1 });
    await act(async () => {});
    expect(promptPort.calls).toHaveLength(3);
    expect(view.onSent).toHaveBeenCalledOnce();
  });

  it('a_failure_asks_before_the_next_send_unless_the_host_typed_nothing', async () => {
    for (const [error, sends] of [[new TerminalActionError('terminal_busy', 'a menu is open'), 2], [new Error('no answer'), 1]] as const) {
      const promptPort = new MemoryPromptPort();
      const sendPrompt = vi.spyOn(promptPort, 'sendPrompt').mockRejectedValue(error);
      await toDescribe({ promptPort });
      type('a chart');
      for (let press = 0; press < 2; press += 1) {
        fireEvent.click(button('Send'));
        await act(async () => {});
      }
      expect(sendPrompt).toHaveBeenCalledTimes(sends);
      cleanup();
    }
  });

  it('the_question_names_the_agent_that_may_have_the_request', async () => {
    const promptPort = new MemoryPromptPort();
    promptPort.setOutcome('unsubmitted');
    const view = await toDescribe({ promptPort });
    type('a chart');
    const press = async (name: string) => {
      fireEvent.click(button(name), { detail: 1 });
      await act(async () => {});
    };
    await press('Send');
    view.describeNow.mockReturnValue({ ...ENABLED, agent: { ...AGENT, id: 'hc:other' as TermId, name: 'codex' }, label: 'codex' });
    await press('Send');
    expect(screen.getByText('Sends to codex')).toBeTruthy();
    await press('Send');
    expect(screen.getByRole('alert').textContent).toBe('Send it again? claude may already have the last one: look there first.');
    await press('Send again');
    expect(promptPort.calls.map((call) => call.terminal)).toEqual(['hc:agent', 'hc:other']);
    await press('Send');
    expect(screen.getByRole('alert').textContent).toContain('claude and codex may already have');
  });

  it('the_question_tells_terminals_of_one_name_apart', async () => {
    const promptPort = new MemoryPromptPort();
    promptPort.setOutcome('unsubmitted');
    const codex = (id: string) => ({ ...ENABLED, agent: { ...AGENT, id: id as TermId, name: 'codex' }, label: 'codex' });
    const view = await toDescribe({ promptPort, describe: codex('t3') });
    type('a chart');
    const press = async (name: string) => {
      fireEvent.click(button(name), { detail: 1 });
      await act(async () => {});
    };
    await press('Send');
    view.describeNow.mockReturnValue(codex('t5'));
    await press('Send');
    await press('Send');
    expect(screen.getByRole('alert').textContent).toContain('again? codex · t3 may already have');
    await press('Send again');
    await press('Send');
    expect(screen.getByRole('alert').textContent).toContain('again? codex · t3 and codex · t5 may already have');
    expect(promptPort.calls.map((call) => call.terminal)).toEqual(['t3', 't5']);
  });

  it('the_question_goes_by_the_present_name_of_the_terminal_shown', async () => {
    const promptPort = new MemoryPromptPort();
    promptPort.setOutcome('unsubmitted');
    const named = (id: string, name: string) => ({ ...ENABLED, agent: { ...AGENT, id: id as TermId, name }, label: name });
    const view = await toDescribe({ promptPort, describe: named('t3', 'codex') });
    type('a chart');
    const press = async (name: string) => {
      fireEvent.click(button(name), { detail: 1 });
      await act(async () => {});
    };
    await press('Send');
    view.describeNow.mockReturnValue(named('t5', 'reviewer'));
    await press('Send');
    await press('Send');
    await press('Send again');
    view.describeNow.mockReturnValue(named('t5', 'codex'));
    await press('Send');
    expect(screen.getByRole('alert').textContent).toContain('again? codex · t3 and codex · t5 may already have');
  });

  it('a_rejection_stays_open_with_the_text_kept_and_the_message', async () => {
    const promptPort = new MemoryPromptPort();
    promptPort.fail('not an agent');
    const view = await toDescribe({ promptPort });
    type('a chart');
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe("Couldn't send to claude: not an agent");
    expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('a chart');
    expect(view.onSent).not.toHaveBeenCalled();
    expect(view.onClose).not.toHaveBeenCalled();
  });

  it('send_rereads_describe_and_sends_nothing_when_it_is_no_longer_enabled', async () => {
    const view = await toDescribe();
    type('a chart');
    view.describeNow.mockReturnValue({ enabled: false, reason: 'Click an agent terminal first' });
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('Click an agent terminal first');
    expect(view.promptPort?.calls).toHaveLength(0);
  });

  it('send_to_a_different_terminal_than_the_one_shown_updates_the_recipient_and_needs_a_fresh_send', async () => {
    const view = await toDescribe();
    type('a chart');
    const other: DescribeOption = {
      enabled: true,
      agent: { ...AGENT, id: 'hc:other' as TermId, name: 'codex' },
      session: SESSION,
      label: 'codex',
    };
    view.describeNow.mockReturnValue(other);
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(view.promptPort?.calls).toHaveLength(0);
    expect(screen.getByText('Sends to codex')).toBeTruthy();
    expect(screen.getByRole('alert').textContent).toContain('codex');
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(view.promptPort?.calls).toEqual([
      { hostId: HOST, terminal: 'hc:other', text: describeRequest('t1', 'a chart'), expected: SESSION },
    ]);
    expect(view.onSent).toHaveBeenCalledTimes(1);
  });

  it('send_on_a_new_backend_instance_than_the_one_shown_sends_nothing_until_confirmed', async () => {
    const view = await toDescribe();
    type('a chart');
    const moved: ActionSession = { connectionNumber: '4' as DecimalU64, instance: 'core-2' };
    view.describeNow.mockReturnValue({ ...ENABLED, session: moved });
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(view.promptPort?.calls).toHaveLength(0);
    expect(screen.getByRole('alert')).toBeTruthy();
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(view.promptPort?.calls).toEqual([
      { hostId: HOST, terminal: 'hc:agent', text: describeRequest('t1', 'a chart'), expected: moved },
    ]);
  });

  it('a_send_while_the_tile_is_awaited_does_nothing', async () => {
    const view = await toDescribe({ waiting: true });
    type('a chart');
    fireEvent.click(button('Send'));
    expect(view.promptPort?.calls).toHaveLength(0);
  });

  it('send_never_moves_the_focus_into_a_terminal', async () => {
    const terminal = document.createElement('div');
    terminal.tabIndex = 0;
    document.body.append(terminal);
    const view = await toDescribe();
    type('a chart');
    terminal.focus();
    fireEvent.click(button('Send'));
    await act(async () => {});
    expect(view.onSent).toHaveBeenCalled();
    expect(document.activeElement).toBe(terminal);
  });

  describe('a recipient lost and back again', () => {
    const LOST: DescribeOption = { enabled: false, reason: 'Click an agent terminal first' };

    it('send_after_a_brief_loss_of_status_works_again_for_the_same_agent_with_the_draft_kept', async () => {
      const view = await toDescribe();
      type('a chart');
      // The status drops, and Send finds it gone.
      view.live(LOST);
      fireEvent.click(button('Send'));
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(0);
      expect(screen.getByRole('alert').textContent).toBe('Click an agent terminal first');
      expect(isDisabled(button('Send'))).toBe(true);
      // The status returns while the chooser is open.
      view.live(ENABLED);
      expect(screen.getByText('Sends to claude')).toBeTruthy();
      expect(screen.queryByText('Click an agent terminal first')).toBeNull();
      expect(screen.queryByRole('alert')).toBeNull();
      expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('a chart');
      expect(isDisabled(button('Send'))).toBe(false);
      expect(view.promptPort?.calls).toHaveLength(0);
      fireEvent.click(button('Send'));
      await act(async () => {});
      expect(view.promptPort?.calls).toEqual([
        { hostId: HOST, terminal: 'hc:agent', text: describeRequest('t1', 'a chart'), expected: SESSION },
      ]);
      expect(view.onSent).toHaveBeenCalledTimes(1);
    });

    it('a_different_agent_that_appears_is_shown_as_a_change_and_sent_only_on_a_fresh_send', async () => {
      const view = await toDescribe();
      type('a chart');
      view.live(LOST);
      fireEvent.click(button('Send'));
      await act(async () => {});
      const other: DescribeOption = {
        enabled: true,
        agent: { ...AGENT, id: 'hc:other' as TermId, name: 'codex' },
        session: SESSION,
        label: 'codex',
      };
      view.live(other);
      expect(view.promptPort?.calls).toHaveLength(0);
      expect(screen.getByText('Sends to codex')).toBeTruthy();
      expect(screen.getByRole('alert').textContent).toContain('It now goes to codex');
      fireEvent.click(button('Send'));
      await act(async () => {});
      expect(view.promptPort?.calls.map((call) => call.terminal)).toEqual(['hc:other']);
    });

    it('the_same_agent_back_on_another_backend_session_is_shown_as_a_change', async () => {
      const view = await toDescribe();
      type('a chart');
      view.live(LOST);
      fireEvent.click(button('Send'));
      await act(async () => {});
      const moved: ActionSession = { connectionNumber: '4' as DecimalU64, instance: 'core-2' };
      view.live({ ...ENABLED, session: moved });
      expect(screen.getByRole('alert').textContent).toContain('It now goes to claude');
      expect(view.promptPort?.calls).toHaveLength(0);
      fireEvent.click(button('Send'));
      await act(async () => {});
      expect(view.promptPort?.calls.map((call) => call.expected)).toEqual([moved]);
    });

    it('a_shown_recipient_is_not_replaced_by_a_newer_option_before_send', async () => {
      const view = await toDescribe();
      type('a chart');
      const other: DescribeOption = {
        enabled: true,
        agent: { ...AGENT, id: 'hc:other' as TermId, name: 'codex' },
        session: SESSION,
        label: 'codex',
      };
      view.live(other);
      // Still shows claude: the change is found and shown at Send, which sends nothing.
      expect(screen.getByText('Sends to claude')).toBeTruthy();
      fireEvent.click(button('Send'));
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(0);
      expect(screen.getByText('Sends to codex')).toBeTruthy();
    });

    it('a_lost_recipient_follows_a_changed_reason_and_comes_back_on_the_choices_step_too', async () => {
      const view = mount({ describe: { enabled: false, reason: 'No agent terminal in this space' } });
      expect(isDisabled(option('describe'))).toBe(true);
      const focused = document.activeElement;
      view.live(LOST);
      expect(screen.getByText('Click an agent terminal first')).toBeTruthy();
      view.live(ENABLED);
      expect(isDisabled(option('describe'))).toBe(false);
      expect(option('describe').textContent).toBe('Describe…Ask claude to build it');
      // Nothing moves the focus.
      expect(document.activeElement).toBe(focused);
    });
  });

  describe('a press of Send counts only if it began at the recipient now shown', () => {
    const LOST: DescribeOption = { enabled: false, reason: 'Click an agent terminal first' };
    const OTHER: DescribeOption = {
      enabled: true,
      agent: { ...AGENT, id: 'hc:other' as TermId, name: 'codex' },
      session: SESSION,
      label: 'codex',
    };
    const MOVED: DescribeOption = { ...ENABLED, session: { connectionNumber: '4' as DecimalU64, instance: 'core-1' } };

    /** Describe with a draft whose recipient Send found gone, so Send shows the reason. */
    async function lost() {
      const view = await toDescribe();
      type('a chart');
      view.live(LOST);
      fireEvent.click(button('Send'));
      await act(async () => {});
      expect(isDisabled(button('Send'))).toBe(true);
      return view;
    }

    it.each([
      ['a_different_agent', OTHER, 'It now goes to codex'],
      ['the_same_agent_on_another_session', MOVED, 'It now goes to claude'],
    ])('a_pointer_press_begun_while_disabled_and_released_after_%s_appears_sends_nothing', async (_name, next, notice) => {
      const view = await lost();
      fireEvent.pointerDown(button('Send'));
      view.live(next);
      fireEvent.pointerUp(button('Send'));
      fireEvent.click(button('Send'), { detail: 1 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(0);
      expect(screen.getByRole('alert').textContent).toContain(notice);
      // A fresh press sends.
      fireEvent.pointerDown(button('Send'));
      fireEvent.click(button('Send'), { detail: 1 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(1);
      expect(view.promptPort?.calls[0]?.terminal).toBe(next.enabled ? next.agent.id : null);
      expect(view.promptPort?.calls[0]?.expected).toEqual(next.enabled ? next.session : null);
    });

    it.each([' ', 'Enter'])('a_key_press_%j_begun_while_disabled_and_released_after_a_recipient_appears_sends_nothing', async (key) => {
      const view = await lost();
      fireEvent.keyDown(button('Send'), { key });
      view.live(OTHER);
      fireEvent.keyUp(button('Send'), { key });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(0);
      expect(screen.getByRole('alert').textContent).toContain('It now goes to codex');
      fireEvent.keyDown(button('Send'), { key });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(view.promptPort?.calls.map((call) => call.terminal)).toEqual(['hc:other']);
    });

    it('a_press_held_while_the_same_agent_comes_back_sends_nothing_and_asks_for_a_fresh_send', async () => {
      const view = await lost();
      fireEvent.keyDown(button('Send'), { key: ' ' });
      view.live(ENABLED);
      expect(screen.queryByRole('alert')).toBeNull();
      fireEvent.keyUp(button('Send'), { key: ' ' });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(0);
      expect(screen.getByRole('alert').textContent).toBe('Press Send again to send to claude.');
      expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('a chart');
      fireEvent.pointerDown(button('Send'));
      fireEvent.click(button('Send'), { detail: 1 });
      await act(async () => {});
      expect(view.promptPort?.calls.map((call) => call.terminal)).toEqual(['hc:agent']);
    });

    /** Lets a press retired after its task go. */
    const nextTask = () => act(async () => new Promise<void>((resolve) => setTimeout(resolve, 0)));

    it('a_stale_pointer_release_sends_nothing_though_a_space_press_began_after_the_change', async () => {
      const view = await lost();
      fireEvent.pointerDown(button('Send'));
      view.live(OTHER);
      expect(screen.getByRole('alert').textContent).toContain('It now goes to codex');
      // Send has the focus and Space goes down while the pointer is still down.
      fireEvent.keyDown(button('Send'), { key: ' ' });
      fireEvent.pointerUp(button('Send'));
      fireEvent.click(button('Send'), { detail: 1 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(0);
      expect(screen.getByRole('alert').textContent).toContain('It now goes to codex');
      // The Space press began after codex was shown: its release sends, once.
      fireEvent.keyUp(button('Send'), { key: ' ' });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(view.promptPort?.calls.map((call) => call.terminal)).toEqual(['hc:other']);
    });

    it('a_key_press_does_not_vouch_for_a_pointer_click_or_the_other_way_round', async () => {
      const view = await lost();
      fireEvent.keyDown(button('Send'), { key: 'Enter' });
      fireEvent.pointerDown(button('Send'));
      view.live(OTHER);
      fireEvent.pointerDown(button('Send'));
      // The stale key press still counts against a keyboard click, whatever the pointer did.
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(0);
      fireEvent.click(button('Send'), { detail: 1 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(1);
    });

    it.each([' ', 'Enter'])('an_unrelated_keyup_during_a_held_%j_never_lets_its_release_send', async (key) => {
      const view = await lost();
      fireEvent.keyDown(button('Send'), { key });
      fireEvent.keyDown(button('Send'), { key: 'Shift' });
      view.live(OTHER);
      fireEvent.keyUp(button('Send'), { key: 'Shift' });
      fireEvent.keyDown(button('Send'), { key: 'a' });
      fireEvent.keyUp(button('Send'), { key: 'a' });
      await nextTask();
      fireEvent.keyUp(button('Send'), { key });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(0);
      expect(screen.getByRole('alert').textContent).toContain('It now goes to codex');
      await nextTask();
      fireEvent.keyDown(button('Send'), { key });
      if (key === ' ') fireEvent.keyUp(button('Send'), { key });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(view.promptPort?.calls.map((call) => call.terminal)).toEqual(['hc:other']);
    });

    it('a_fresh_enter_during_a_held_stale_space_sends_once_and_the_space_release_sends_nothing_more', async () => {
      const promptPort = new MemoryPromptPort();
      promptPort.setOutcome('held');
      const view = await toDescribe({ promptPort });
      type('a chart');
      view.live(LOST);
      fireEvent.click(button('Send'));
      await act(async () => {});
      fireEvent.keyDown(button('Send'), { key: ' ' });
      view.live(OTHER);
      await nextTask();
      // Enter is pressed afresh: its click sends; the chooser stays open on `held`.
      fireEvent.keyDown(button('Send'), { key: 'Enter' });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(promptPort.calls).toHaveLength(1);
      fireEvent.keyUp(button('Send'), { key: 'Enter' });
      await nextTask();
      // The Space held since before codex appeared still counts for nothing.
      fireEvent.keyUp(button('Send'), { key: ' ' });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(promptPort.calls).toHaveLength(1);
      expect(view.onSent).not.toHaveBeenCalled();
    });

    it.each([
      ['released_off_send', () => fireEvent.pointerUp(screen.getByRole('heading', { name: 'Add to this tile' }))],
      ['cancelled', () => fireEvent.pointerCancel(button('Send'))],
    ])('a_pointer_press_%s_never_counts_against_the_next_click_only_activation', async (_name, end) => {
      const view = await lost();
      fireEvent.pointerDown(button('Send'));
      end();
      await nextTask();
      view.live(ENABLED);
      act(() => button('Send').click());
      await act(async () => {});
      expect(view.promptPort?.calls.map((call) => call.terminal)).toEqual(['hc:agent']);
      expect(screen.queryByText('Press Send again to send to claude.')).toBeNull();
    });

    it.each([
      ['released_without_a_click', () => fireEvent.keyUp(button('Send'), { key: 'Enter' })],
      ['left_by_blur', () => fireEvent.blur(button('Send'))],
    ])('a_key_press_%s_never_counts_against_the_next_click_only_activation', async (_name, end) => {
      const view = await lost();
      fireEvent.keyDown(button('Send'), { key: 'Enter' });
      end();
      await nextTask();
      view.live(ENABLED);
      act(() => button('Send').click());
      await act(async () => {});
      expect(view.promptPort?.calls.map((call) => call.terminal)).toEqual(['hc:agent']);
    });

    it.each([' ', 'Enter'])('a_key_press_%j_on_an_enabled_send_sends_once', async (key) => {
      const view = await toDescribe();
      type('a chart');
      fireEvent.keyDown(button('Send'), { key });
      fireEvent.click(button('Send'), { detail: 0 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(1);
      expect(view.onSent).toHaveBeenCalledTimes(1);
    });

    it('a_pointer_press_on_an_enabled_send_sends_once_and_moves_no_focus_on_a_live_update', async () => {
      const view = await lost();
      const box = screen.getByRole('textbox');
      expect(document.activeElement).toBe(box);
      view.live(ENABLED);
      expect(document.activeElement).toBe(box);
      fireEvent.pointerDown(button('Send'));
      fireEvent.click(button('Send'), { detail: 1 });
      await act(async () => {});
      expect(view.promptPort?.calls).toHaveLength(1);
    });
  });
});

describe('TileChooser after a press on its own text', () => {
  it('keeps the arrows, the Tab trap and Escape, and returns the focus', () => {
    const opener = document.body.appendChild(document.createElement('button'));
    opener.focus();
    const { onClose } = mount();
    const dialog = screen.getByRole('dialog');
    // As the app's shell is: a focusable ancestor, which a press lands on if the dialog can't take it.
    (dialog.parentElement?.parentElement as HTMLElement).tabIndex = -1;
    const options = [...dialog.querySelectorAll<HTMLElement>('[data-chooser-option]')];
    const buttons = [...dialog.querySelectorAll<HTMLElement>('button')];
    const afterPress = (name: string, init: object = {}) => {
      focusAsAPressDoes(screen.getByRole('heading', { name: 'Add to this tile' }));
      fireEvent.keyDown(document.activeElement as Element, { key: name, ...init });
      return document.activeElement;
    };
    expect(afterPress('ArrowDown')).toBe(options[0]);
    expect(afterPress('ArrowUp')).toBe(options[options.length - 1]);
    expect(afterPress('Tab')).toBe(buttons[0]);
    expect(afterPress('Tab', { shiftKey: true })).toBe(buttons[buttons.length - 1]);
    afterPress('Escape');
    expect(onClose).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(opener);
  });
});
