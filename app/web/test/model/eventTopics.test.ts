import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  BUILT_IN_EVENT_TOPICS, EVENT_CHOICES, EVENT_PATTERNS_MAX, EVENT_PATTERN_MAX, defaultEventChoices, eventTopics,
  isEventPattern, waitingFor,
} from '../../src/model/eventTopics';

/** The daemon's `events_type_listing` test holds this file to its own list and check. */
const daemon = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'events-topics.json'), 'utf8'),
) as { built_in: string[]; patterns_max: number; pattern_max_bytes: number; accepted: string[]; refused: string[] };

const matches = (pattern: string, topic: string) => pattern.endsWith('*')
  ? topic.length > pattern.length - 1 && topic.startsWith(pattern.slice(0, -1)) : topic === pattern;
const topicsOf = (ticked: string[], typed: string | null = null) => eventTopics(new Set(ticked), typed);

describe('event topics', () => {
  afterEach(() => vi.restoreAllMocks());

  it('the_apps_topics_and_limits_are_the_daemons', () => {
    expect(BUILT_IN_EVENT_TOPICS).toEqual(daemon.built_in);
    expect(EVENT_PATTERNS_MAX).toBe(daemon.patterns_max);
    expect(EVENT_PATTERN_MAX).toBe(daemon.pattern_max_bytes);
  });

  it.each(daemon.built_in)('exactly_one_choice_shows: %s', (topic) => {
    const showing = EVENT_CHOICES.filter((choice) => choice.patterns.some((pattern) => matches(pattern, topic)));
    expect(showing).toHaveLength(1);
  });

  it('every_choice_is_one_the_daemon_takes_and_all_of_them_fit', () => {
    for (const pattern of EVENT_CHOICES.flatMap((choice) => choice.patterns)) {
      expect(isEventPattern(pattern), pattern).toBe(true);
    }
    expect(topicsOf(EVENT_CHOICES.map((choice) => choice.id))).toEqual({
      topics: 'agent.status agent.turn agent/* terminal.* panel.* layout.changed issue.* pull_request.* plugin/*',
    });
  });

  it('takes_and_refuses_what_the_daemon_does', () => {
    for (const pattern of daemon.accepted) expect(isEventPattern(pattern), pattern).toBe(true);
    for (const pattern of daemon.refused) expect(isEventPattern(pattern), pattern).toBe(false);
  });

  it('starts_with_what_agents_do', () => {
    expect(eventTopics(defaultEventChoices(), null)).toEqual({ topics: 'agent.status agent.turn agent/*' });
  });

  it('sends_a_topic_once_and_leaves_out_what_another_covers', () => {
    expect(topicsOf(['messages'], 'agent/* agent/a, agent/b.*')).toEqual({ topics: 'agent/*' });
    expect(topicsOf(['agents'], 'agent.*')).toEqual({ topics: 'agent.*' });
    // `agent/a.*` names longer topics only, so the exact name is one more.
    expect(topicsOf([], 'agent/a.* agent/a.')).toEqual({ topics: 'agent/a.* agent/a.' });
  });

  it('leaves_out_what_a_prefix_covers_at_any_depth_and_in_any_order', () => {
    expect(topicsOf([], 'agent/a.b.c agent/a.b.* agent/ab agent/a.*')).toEqual({ topics: 'agent/ab agent/a.*' });
    expect(topicsOf([], 'plugin/gh/a.b plugin/jira/a plugin/gh/*')).toEqual({ topics: 'plugin/jira/a plugin/gh/*' });
    expect(topicsOf([], 'issue.refreshed pull_request.selected issue.*')).toEqual({
      topics: 'pull_request.selected issue.*',
    });
  });

  it('a_huge_paste_is_refused_without_comparing_its_names_pair_by_pair', () => {
    const count = 3_000;
    const typed = Array.from({ length: count }, (_, i) => `plugin/gh/topic${i}`).join(' ');
    const looks = [
      vi.spyOn(String.prototype, 'startsWith'), vi.spyOn(String.prototype, 'endsWith'), vi.spyOn(Set.prototype, 'has'),
    ];
    const result = topicsOf(['agents', 'messages'], typed);
    const made = looks.reduce((sum, look) => sum + look.mock.calls.length, 0);
    vi.restoreAllMocks();
    expect(result).toEqual({
      error: 'This makes 3003 names or prefixes, and a panel takes up to 16. Remove 2987.',
    });
    // Pair by pair it was over 9 million.
    expect(made).toBeLessThan(count * 20);
  });

  it('says_what_an_empty_panel_waits_for_in_the_forms_words', () => {
    const nothing = 'Nothing yet. The events chosen for this panel appear here as they happen.';
    for (const [topics, text] of [
      [undefined, nothing],
      ['', nothing],
      ['agent.status agent.turn', "Waiting for agents' status and turns."],
      ['agent.*', "Waiting for agents' status and turns."],
      ['agent.status agent.turn agent/*', "Waiting for agents' status and turns, and messages between agents."],
      ['agent/* terminal.*', 'Waiting for messages between agents and terminals.'],
      ['panel.* layout.* plugin/*', "Waiting for panels, layout changes, and plugins' events."],
      ['issue.* pull_request.*', 'Waiting for issues and pull requests.'],
      // Part of a choice is named, not taken for the whole of it.
      ['agent.status', 'Waiting for agent.status.'],
      ['issue.*', 'Waiting for issue.*.'],
      ['agent/* agent/build.*', 'Waiting for messages between agents.'],
      ['agent/build.* plugin/gh/merged', 'Waiting for agent/build.* and plugin/gh/merged.'],
      ['terminal.* agent/a agent/b agent/c agent/d', 'Waiting for terminals, agent/a, agent/b, agent/c, and agent/d.'],
      ['agent/a agent/b agent/c agent/d agent/e', 'Waiting for agent/a, agent/b, agent/c, and 2 more.'],
    ] as const) expect(waitingFor(topics)).toBe(text);
    // Each box of the form gives its own words back.
    for (const { id, label } of EVENT_CHOICES) {
      const made = topicsOf([id]) as { topics: string };
      expect(waitingFor(made.topics)).toBe(`Waiting for ${label.charAt(0).toLowerCase()}${label.slice(1)}.`);
    }
  });

  it('says_when_nothing_is_chosen', () => {
    expect(topicsOf([])).toEqual({ error: 'Choose at least one kind of event.' });
    expect(topicsOf([], ' ')).toEqual({ error: 'Type a topic, or choose a kind of event.' });
    expect(topicsOf(['panels'], ' ')).toEqual({ topics: 'panel.*' });
  });

  it('names_the_malformed_topic_cut_when_long', () => {
    expect(topicsOf(['panels'], 'agent/a Build')).toEqual({
      error: "“Build” isn't a topic. Type a full name, or the start of one with .* or /* at the end.",
    });
    expect(topicsOf([], `x${'y'.repeat(200)}`)).toMatchObject({ error: expect.stringContaining(`${'y'.repeat(39)}…”`) });
  });

  it('counts_the_choices_and_the_names_together_up_to_the_daemons_limit', () => {
    const names = (n: number) => Array.from({ length: n }, (_, i) => `agent/n${i}`).join(' ');
    expect(topicsOf(['agents'], names(14))).toHaveProperty('topics');
    expect(topicsOf(['agents'], names(16))).toEqual({
      error: 'This makes 18 names or prefixes, and a panel takes up to 16. Remove 2.',
    });
  });
});
