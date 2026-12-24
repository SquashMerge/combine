import { describe, expect, it } from 'vitest';
import type { DecimalU64, TermId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import type { LastAgent } from '../../src/model/lastAgent';
import {
  ALREADY_OPEN,
  DESCRIBE_MAX_LENGTH,
  NO_AGENT_TERMINAL,
  NO_FOCUSED_AGENT,
  NO_PROMPT_PORT,
  NO_SPAWN,
  changedRecipientText,
  cleanDescription,
  describeOption,
  describeRequest,
  existingTerminalRows,
  herdrOption,
  pinTarget,
  sameDescribe,
  sameRecipient,
  UNPINNABLE,
} from '../../src/model/tileChooser';
import { agent, terminal } from '../support/snapshots';
import { oneTab } from '../support/memoryLayoutPort';

describe('herdrOption', () => {
  it('is_disabled_without_a_spawn_port', () => {
    expect(herdrOption(true)).toEqual({ enabled: true });
    expect(herdrOption(false)).toEqual({ enabled: false, reason: "Terminals can't be started here" });
    expect(NO_SPAWN).toBe("Terminals can't be started here");
  });
});

describe('describeOption', () => {
  const claude = terminal('hc:t1', 'claude', 'claude', 'running', agent('idle'));
  const shell = terminal('hc:t2', 'shell');
  const gone = terminal('hc:t3', 'old', 'old', 'exited', agent('done'));
  const last: LastAgent = { terminal: claude, session: { connectionNumber: '3' as DecimalU64, instance: 'core-a' } };

  it('describe_option_reasons_in_order', () => {
    const reason = (option: ReturnType<typeof describeOption>) => (option.enabled ? null : option.reason);
    expect(reason(describeOption(false, [], null, 'mac', 1))).toBe(NO_PROMPT_PORT);
    expect(reason(describeOption(false, [claude], last, 'mac', 1))).toBe('Not available');
    expect(reason(describeOption(true, [shell, gone], last, 'mac', 1))).toBe(NO_AGENT_TERMINAL);
    expect(reason(describeOption(true, [shell], null, 'mac', 1))).toBe('No agent terminal in this space');
    expect(reason(describeOption(true, [claude], null, 'mac', 1))).toBe(NO_FOCUSED_AGENT);
    expect(NO_FOCUSED_AGENT).toBe('Click an agent terminal first');
  });

  it('refuses_the_remembered_agent_in_the_daemons_words_after_the_other_reasons', () => {
    const refused = { ...claude, promptRefusal: 'why not' };
    const lastRefused: LastAgent = { ...last, terminal: refused };
    expect(describeOption(true, [refused], lastRefused, 'mac', 1)).toEqual({ enabled: false, reason: 'why not' });
    expect(describeOption(false, [refused], lastRefused, 'mac', 1)).toEqual({ enabled: false, reason: NO_PROMPT_PORT });
    expect(describeOption(true, [shell], lastRefused, 'mac', 1)).toEqual({ enabled: false, reason: NO_AGENT_TERMINAL });
  });

  it('labels_the_agent_with_the_host_only_when_several_hosts_are_configured', () => {
    expect(describeOption(true, [claude], last, 'mac', 1)).toEqual({
      enabled: true,
      agent: claude,
      session: last.session,
      label: 'claude',
    });
    const several = describeOption(true, [claude], last, 'mac', 2);
    expect(several.enabled && several.label).toBe('claude on mac');
  });
});

describe('sameDescribe', () => {
  const claude = terminal('hc:t1', 'claude', 'claude', 'running', agent('idle'));
  const session = { connectionNumber: '3' as DecimalU64, instance: 'core-a' };
  const shown = { enabled: true as const, agent: claude, session, label: 'claude' };

  it('compares_the_recipient_by_terminal_and_session_and_the_option_by_label_or_reason', () => {
    expect(sameRecipient(shown, { ...shown, label: 'renamed' })).toBe(true);
    expect(sameRecipient(shown, { ...shown, agent: { ...claude, id: 'hc:t2' as TermId } })).toBe(false);
    expect(sameRecipient(shown, { ...shown, session: { ...session, connectionNumber: '4' as DecimalU64 } })).toBe(false);
    expect(sameRecipient(shown, { ...shown, session: { ...session, instance: 'core-b' } })).toBe(false);
    expect(sameDescribe(shown, { ...shown })).toBe(true);
    expect(sameDescribe(shown, { ...shown, label: 'renamed' })).toBe(false);
    expect(sameDescribe(shown, { enabled: false, reason: NO_FOCUSED_AGENT })).toBe(false);
    expect(sameDescribe({ enabled: false, reason: NO_FOCUSED_AGENT }, { enabled: false, reason: NO_FOCUSED_AGENT })).toBe(true);
    expect(sameDescribe({ enabled: false, reason: NO_FOCUSED_AGENT }, { enabled: false, reason: NO_AGENT_TERMINAL })).toBe(false);
    expect(changedRecipientText('codex')).toBe(
      'The agent for this request changed. It now goes to codex: press Send again to confirm.',
    );
  });
});

describe('describeRequest', () => {
  it('describe_request_is_the_template_with_the_tile_quoted_and_controls_removed', () => {
    expect(describeRequest('t7', 'a board\nof PRs\tby author')).toBe(
      'Please build a Combine panel for this space and show it in tile "t7": call create_panel (or create a plugin panel) with placement "t7". What the user asked for:\na board\nof PRs\tby author',
    );
    expect(describeRequest('t7', 'x\u001b[31m\u0000y\u007f\u0085z')).toMatch(/:\nx\[31myz$/);
    expect(cleanDescription('a\u0008b\u000bc\u001fd\u009fe\nf\tg')).toBe('abcde\nf\tg');
    expect(describeRequest('t7', '  \n\t ')).toBeNull();
    expect(describeRequest('t7', '\u001b\u0000')).toBeNull();
    expect(describeRequest('t7', 'a'.repeat(DESCRIBE_MAX_LENGTH))).not.toBeNull();
    expect(describeRequest('t7', 'a'.repeat(DESCRIBE_MAX_LENGTH + 1))).toBeNull();
    expect(describeRequest('t7', `${'a'.repeat(DESCRIBE_MAX_LENGTH)}\u001b`)).not.toBeNull();
  });
});

describe('pinTarget', () => {
  const layout = (over: Partial<LayoutSnapshot> = {}): LayoutSnapshot => ({
    space: '/work',
    layoutRevision: '1' as DecimalU64,
    tabs: oneTab({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['.terminal/core-a/hc:t9'], active: null },
      b: { type: 'tile', id: 't2', panels: [], active: null },
    }),
    readOnly: false,
    error: null,
    dropped: null,
    ...over,
  });
  const term = (id: string) => id as TermId;

  it('pin_target_pins_into_a_writable_layout_holding_the_tile', () => {
    expect(pinTarget(layout(), 't2', 'core-a', term('hc:t8'))).toEqual({
      kind: 'pin',
      tab: '.terminal/core-a/hc:t8',
    });
  });

  it('pin_target_falls_back_when_any_condition_fails', () => {
    const fallback = { kind: 'fallback' };
    expect(pinTarget(null, 't2', 'core-a', term('hc:t8'))).toEqual(fallback);
    expect(pinTarget(layout({ readOnly: true }), 't2', 'core-a', term('hc:t8'))).toEqual(fallback);
    expect(pinTarget(layout(), 't9', 'core-a', term('hc:t8'))).toEqual(fallback);
    expect(pinTarget(layout(), 't2', null, term('hc:t8'))).toEqual(fallback);
    expect(pinTarget(layout(), 't2', 'bad/instance', term('hc:t8'))).toEqual(fallback);
    expect(pinTarget(layout(), 't2', 'core-a', term('hc:t9'))).toEqual(fallback);
  });

  it('pin_target_finds_the_tile_in_any_layout_tab_and_a_holder_only_in_that_tab', () => {
    const tabs = [
      ...layout().tabs,
      { id: 'lt-1', name: null, root: { type: 'tile' as const, id: 't9', panels: [], active: null } },
    ];
    // `hc:t9` is pinned in the first tab, which doesn't keep the second from pinning it too.
    expect(pinTarget(layout({ tabs }), 't9', 'core-a', term('hc:t9'))).toEqual({
      kind: 'pin',
      tab: '.terminal/core-a/hc:t9',
    });
    expect(pinTarget(layout({ tabs }), 't2', 'core-a', term('hc:t9'))).toEqual({ kind: 'fallback' });
  });
});

describe('existingTerminalRows', () => {
  const held: LayoutSnapshot = {
    space: '/work',
    layoutRevision: '1' as DecimalU64,
    tabs: oneTab({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['.terminal/core-a/hc:t9', '.active-terminal'], active: null },
      b: { type: 'tile', id: 't2', panels: [], active: null },
    }),
    readOnly: false,
    error: null,
    dropped: null,
  };
  const heldRoot = held.tabs[0]!.root;
  const pinned = terminal('hc:t9', 'claude', 'claude', 'running');
  const free = terminal('hc:t8', 'zsh', 'zsh', 'idle');

  it('keeps_the_rails_order_and_marks_a_terminal_a_tile_pins', () => {
    const rows = existingTerminalRows([free, pinned], heldRoot, 'core-a');
    expect(rows.map((row) => [row.terminal.id, row.reason])).toEqual([
      ['hc:t8', null],
      ['hc:t9', ALREADY_OPEN],
    ]);
  });

  it('a_pin_on_another_backend_instance_does_not_count', () => {
    expect(existingTerminalRows([pinned], heldRoot, 'core-b').map((row) => row.reason)).toEqual([null]);
  });

  it('with_no_backend_instance_or_no_live_layout_nothing_is_marked_open', () => {
    expect(existingTerminalRows([pinned], heldRoot, null).map((row) => row.reason)).toEqual([UNPINNABLE]);
    expect(existingTerminalRows([pinned], null, 'core-a').map((row) => row.reason)).toEqual([null]);
  });
});
