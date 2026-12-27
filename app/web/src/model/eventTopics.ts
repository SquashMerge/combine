/** The daemon's built-in topics, in its order; a test holds them to it. */
export const BUILT_IN_EVENT_TOPICS: readonly string[] = [
  'agent.status',
  'agent.turn',
  'terminal.created',
  'terminal.finished',
  'terminal.lost',
  'terminal.restarted',
  'panel.created',
  'panel.state',
  'panel.rendered',
  'panel.render_failed',
  'panel.closed',
  'panel.removed',
  'panel.pinned',
  'layout.changed',
  'issue.selected',
  'issue.refreshed',
  'pull_request.selected',
  'pull_request.refreshed',
];

/** The most names and prefixes one Events panel takes; a prefix can stand for any number of topics. */
export const EVENT_PATTERNS_MAX = 16;
/** The longest one of them can be, in bytes; every character it can hold is one byte. */
export const EVENT_PATTERN_MAX = 128;

/** One checkbox of the Events panel's form: what it is called, what it shows and the topics it stands for. */
export interface EventChoice {
  id: string;
  label: string;
  hint: string;
  patterns: readonly string[];
  /** Whether it is ticked when the form opens. */
  ticked: boolean;
}

/** Every built-in topic belongs to exactly one of these, which a test checks. */
export const EVENT_CHOICES: readonly EventChoice[] = [
  {
    id: 'agents',
    label: "Agents' status and turns",
    hint: "When an agent starts working, finishes a turn or needs you, with the agent's name.",
    patterns: ['agent.status', 'agent.turn'],
    ticked: true,
  },
  {
    id: 'messages',
    label: 'Messages between agents',
    hint: 'When an agent sends an event to the others: who sent it, its name and the start of its content.',
    patterns: ['agent/*'],
    ticked: true,
  },
  {
    id: 'terminals',
    label: 'Terminals',
    hint: 'When a terminal opens, finishes, is lost or comes back.',
    patterns: ['terminal.*'],
    ticked: false,
  },
  {
    id: 'panels',
    label: 'Panels',
    hint: 'When a panel is created, updated, closed or removed, or fails.',
    patterns: ['panel.*'],
    ticked: false,
  },
  {
    id: 'layout',
    label: 'Layout changes',
    hint: 'When tiles or their tabs are rearranged.',
    patterns: ['layout.changed'],
    ticked: false,
  },
  {
    id: 'items',
    label: 'Issues and pull requests',
    hint: 'When a panel loads them again, with the first few, or you select one.',
    patterns: ['issue.*', 'pull_request.*'],
    ticked: false,
  },
  {
    id: 'plugins',
    label: "Plugins' events",
    hint: 'When a plugin sends an event of its own: its name and the start of its content.',
    patterns: ['plugin/*'],
    ticked: false,
  },
];

function isPrefix(pattern: string): boolean {
  return pattern.endsWith('.*') || pattern.endsWith('/*');
}

const AGENT_TOPIC = /^agent\/[a-z0-9_.-]{1,64}$/;
const PLUGIN_TOPIC = /^plugin\/[a-z][a-z0-9-]{0,31}\/[a-z0-9_.-]{1,64}$/;
const PLUGIN_STEM = /^plugin\/(?:[a-z][a-z0-9-]{0,31}\/(?:[a-z0-9_.-]{0,62}\.)?)?$/;
const STEM = /^[a-z0-9][a-z0-9_./-]*$/;

/** Whether the daemon takes `pattern` as one of an Events panel's topics (`parse_topics_param`). */
export function isEventPattern(pattern: string): boolean {
  if (pattern.length > EVENT_PATTERN_MAX) return false;
  if (!isPrefix(pattern)) {
    return AGENT_TOPIC.test(pattern) || PLUGIN_TOPIC.test(pattern) || BUILT_IN_EVENT_TOPICS.includes(pattern);
  }
  const stem = pattern.slice(0, -1);
  return STEM.test(stem)
    && (stem.startsWith('agent/') || PLUGIN_STEM.test(stem)
      || BUILT_IN_EVENT_TOPICS.some((topic) => topic.length > stem.length && topic.startsWith(stem)));
}

/**
 * Whether another of `patterns` names every topic `pattern` does. It looks up the few prefixes
 * `pattern` can lie within, so a huge pasted list isn't compared pair by pair.
 */
function isCovered(pattern: string, patterns: ReadonlySet<string>): boolean {
  const stem = isPrefix(pattern) ? pattern.slice(0, -1) : pattern;
  // The stem's last character is left out: a prefix names longer topics only, and never covers itself.
  for (let at = 0; at < stem.length - 1; at += 1) {
    const separator = stem[at] === '.' || stem[at] === '/';
    if (separator && patterns.has(`${stem.slice(0, at + 1)}*`)) return true;
  }
  return false;
}

const SHOWN_MAX = 40;

function quoted(text: string): string {
  return `“${text.length > SHOWN_MAX ? `${text.slice(0, SHOWN_MAX)}…` : text}”`;
}

export type EventTopics = { topics: string } | { error: string };

/**
 * The `topics` parameter for the ticked choices and what was typed: `typed` is null while the text
 * field isn't in use. A topic named twice, or already within another, is sent once.
 */
export function eventTopics(ticked: ReadonlySet<string>, typed: string | null): EventTopics {
  const names = (typed ?? '').split(/[\s,]+/).filter((name) => name !== '');
  const wrong = names.find((name) => !isEventPattern(name));
  if (wrong !== undefined) {
    return {
      error: `${quoted(wrong)} isn't a topic. Type a full name, or the start of one with .* or /* at the end.`,
    };
  }
  const chosen = EVENT_CHOICES.filter((choice) => ticked.has(choice.id)).flatMap((choice) => choice.patterns);
  const all = new Set([...chosen, ...names]);
  const patterns = [...all].filter((pattern) => !isCovered(pattern, all));
  if (patterns.length === 0) {
    return { error: typed === null ? 'Choose at least one kind of event.' : 'Type a topic, or choose a kind of event.' };
  }
  const over = patterns.length - EVENT_PATTERNS_MAX;
  if (over > 0) {
    return {
      error: `This makes ${patterns.length} names or prefixes, and a panel takes up to ${EVENT_PATTERNS_MAX}. Remove ${over}.`,
    };
  }
  return { topics: patterns.join(' ') };
}

/** The choices ticked when the form opens. */
export function defaultEventChoices(): ReadonlySet<string> {
  return new Set(EVENT_CHOICES.filter((choice) => choice.ticked).map((choice) => choice.id));
}

/** The topics an empty panel names one by one, besides the form's choices. */
const NAMED_MAX = 3;

function listed(items: readonly string[]): string {
  const last = items[items.length - 1] ?? '';
  if (items.length < 2) return last;
  // With an "and" inside an item, a comma keeps the last one apart.
  const comma = items.length > 2 || items.some((item) => item.includes(' and ')) ? ',' : '';
  return `${items.slice(0, -1).join(', ')}${comma} and ${last}`;
}

/** What an Events panel without events says it waits for, in the form's words, or by name for a topic the form has no box for. */
export function waitingFor(topics: string | undefined): string {
  const patterns = (topics ?? '').split(' ').filter((pattern) => pattern !== '');
  if (patterns.length === 0) return 'Nothing yet. The events chosen for this panel appear here as they happen.';
  const all = new Set(patterns);
  const within = (pattern: string, of: ReadonlySet<string>): boolean => of.has(pattern) || isCovered(pattern, of);
  const choices = EVENT_CHOICES.filter((choice) => choice.patterns.every((pattern) => within(pattern, all)));
  const chosen = new Set(choices.flatMap((choice) => choice.patterns));
  const rest = patterns.filter((pattern) => {
    if (within(pattern, chosen)) return false;
    // `agent.*` is both of the first choice's topics, and nothing else.
    const same = isPrefix(pattern) ? BUILT_IN_EVENT_TOPICS.filter((topic) => topic.startsWith(pattern.slice(0, -1))) : [];
    return same.length === 0 || !same.every((topic) => within(topic, chosen));
  });
  const over = rest.length - NAMED_MAX;
  return `Waiting for ${listed([
    ...choices.map(({ label }) => label.charAt(0).toLowerCase() + label.slice(1)),
    ...(over > 1 ? [...rest.slice(0, NAMED_MAX), `${over} more`] : rest),
  ])}.`;
}
