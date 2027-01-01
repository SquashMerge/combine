import { asRecord, ModelError } from './ids';

/**
 * Setting up this Mac, updating it and removing Combine from it, as the app's `setup-changed` says it
 * (SPEC, Setting up a Mac from the app).
 * The app does it; the page shows it and gives back only the ID of the plan it showed.
 */

/** What a look is for. The first finds a setup or an update, whichever this Mac needs. */
export type SetupLook = 'this_mac' | 'removal';

const TASKS = ['set_up', 'update', 'remove'] as const;
export type SetupTask = (typeof TASKS)[number];

export const SETUP_STEPS = [
  'programs', 'herdr_core', 'service_file', 'start', 'host', 'replace', 'restart', 'remove_service', 'remove_programs',
] as const;
export type SetupStep = (typeof SETUP_STEPS)[number];

const PLAN_KINDS = [
  'connect', 'other_protocol', 'locked', 'finish', 'silent', 'set_up', 'stop',
  'update', 'finish_update', 'up_to_date', 'newer', 'remove', 'not_installed',
] as const;
export type PlanKind = (typeof PLAN_KINDS)[number];

/** Something that was found: a code for the page, a text for the user, and a command that helps. */
export interface Finding {
  code: string;
  text: string;
  command: string | null;
}

export interface SetupPlan {
  id: string;
  plan: PlanKind;
  /** The app's. */
  version: string;
  /** The one on this Mac, of an update or a removal. */
  installed: string | null;
  steps: SetupStep[];
  found: Finding[];
  /** `bundled` when the one the app carries is installed; null when the plan needs none. */
  herdrCore: 'bundled' | { path: string; version: string } | null;
  /** The daemon's last log lines. */
  log: string[];
  /** The hosts that a removal takes out of the app's list, or the one that an update connects again. */
  entries: string[];
}

/** The last three are only of a run that failed. */
const STEP_STATES = ['running', 'done', 'failed', 'may_still_run', 'not_started'] as const;
export type StepState = (typeof STEP_STATES)[number];

export interface SetupProgress {
  step: SetupStep;
  state: StepState;
}

export type SetupNow =
  /** This app carries nothing to set up a Mac with, or isn't on one. */
  | { kind: 'unavailable' }
  | { kind: 'idle' }
  | { kind: 'looking' }
  | { kind: 'is_set_up' }
  /** `changed`: it takes the place of the plan the user chose, and nothing was done. It can be the same plan again. */
  | { kind: 'planned'; plan: SetupPlan; changed: boolean }
  | { kind: 'running'; plan: SetupPlan; steps: SetupProgress[]; output: string[] }
  /** This Mac is a host of that name now, `already` if it was one before. It may still have to connect. */
  | { kind: 'added'; name: string; already: boolean; combine: string | null; found: Finding[] }
  /** The new version runs. As with `added`, this Mac may still have to connect. */
  | { kind: 'updated'; name: string; version: string; found: Finding[] }
  /** Combine is off this Mac, and `entries` went out of the app's list. */
  | { kind: 'removed'; entries: string[]; found: Finding[] }
  | { kind: 'not_added'; why: string; combine: string | null; found: Finding[] }
  /** After a run, `steps` has what each step of its plan came to. A look has none, and did nothing. */
  | { kind: 'failed'; during: 'look' | 'run'; step: SetupStep | null; steps: SetupProgress[]; entries?: string[]; found: Finding[]; log: string[] };

export interface SetupState {
  /** The highest is the newest. The app leaves states out, so there are gaps. */
  revision: number;
  task: SetupTask;
  now: SetupNow;
}

type Fields = Record<string, unknown>;

const text = (value: unknown, what: string): string => {
  if (typeof value !== 'string') throw new ModelError(`${what} is not a string`);
  return value;
};
const textOrNull = (value: unknown, what: string): string | null => (value === null ? null : text(value, what));
const flag = (value: unknown, what: string): boolean => {
  if (typeof value !== 'boolean') throw new ModelError(`${what} is not a boolean`);
  return value;
};
const list = <T>(value: unknown, what: string, parse: (item: unknown, what: string) => T): T[] => {
  if (!Array.isArray(value)) throw new ModelError(`${what} is not an array`);
  return value.map((item, index) => parse(item, `${what}[${index}]`));
};
const oneOf = <T extends string>(known: readonly T[]) => (value: unknown, what: string): T => {
  const found = known.find((each) => each === value);
  if (found === undefined) throw new ModelError(`${what} is not a known value`);
  return found;
};
const step = oneOf(SETUP_STEPS);
const planKind = oneOf(PLAN_KINDS);
const setupTask = oneOf(TASKS);
const stepState = oneOf(STEP_STATES);
const during = oneOf(['look', 'run'] as const);

function finding(value: unknown, what: string): Finding {
  const r = asRecord(value, what);
  return {
    code: text(r['code'], `${what}.code`),
    text: text(r['text'], `${what}.text`),
    command: textOrNull(r['command'], `${what}.command`),
  };
}

function progress(value: unknown, what: string): SetupProgress {
  const r = asRecord(value, what);
  return { step: step(r['step'], `${what}.step`), state: stepState(r['state'], `${what}.state`) };
}

function herdrCore(value: unknown, what: string): SetupPlan['herdrCore'] {
  if (value === null || value === 'bundled') return value;
  const installed = asRecord(asRecord(value, what)['installed'], `${what}.installed`);
  return { path: text(installed['path'], `${what}.path`), version: text(installed['version'], `${what}.version`) };
}

function plan(value: unknown, what: string): SetupPlan {
  const r = asRecord(value, what);
  return {
    id: text(r['id'], `${what}.id`),
    plan: planKind(r['plan'], `${what}.plan`),
    version: text(r['version'], `${what}.version`),
    installed: r['installed'] === undefined ? null : text(r['installed'], `${what}.installed`),
    steps: list(r['steps'], `${what}.steps`, step),
    found: list(r['found'], `${what}.found`, finding),
    herdrCore: herdrCore(r['herdrCore'], `${what}.herdrCore`),
    log: list(r['log'], `${what}.log`, text),
    entries: r['entries'] === undefined ? [] : list(r['entries'], `${what}.entries`, text),
  };
}

function now(r: Fields): SetupNow {
  const found = (): Finding[] => list(r['found'], 'setup.found', finding);
  const combine = (): string | null => textOrNull(r['combine'], 'setup.combine');
  switch (r['kind']) {
    case 'unavailable':
    case 'idle':
    case 'looking':
    case 'is_set_up':
      return { kind: r['kind'] };
    case 'planned':
      return { kind: 'planned', plan: plan(r['plan'], 'setup.plan'), changed: flag(r['changed'], 'setup.changed') };
    case 'running':
      return {
        kind: 'running',
        plan: plan(r['plan'], 'setup.plan'),
        steps: list(r['steps'], 'setup.steps', progress),
        output: list(r['output'], 'setup.output', text),
      };
    case 'added':
      return {
        kind: 'added', name: text(r['name'], 'setup.name'), already: flag(r['already'], 'setup.already'),
        combine: combine(), found: found(),
      };
    case 'updated':
      return { kind: 'updated', name: text(r['name'], 'setup.name'), version: text(r['version'], 'setup.version'), found: found() };
    case 'removed':
      return { kind: 'removed', entries: list(r['entries'], 'setup.entries', text), found: found() };
    case 'not_added':
      return { kind: 'not_added', why: text(r['why'], 'setup.why'), combine: combine(), found: found() };
    case 'failed':
      return {
        kind: 'failed', during: during(r['during'], 'setup.during'), step: r['step'] === null ? null : step(r['step'], 'setup.step'),
        steps: list(r['steps'], 'setup.steps', progress),
        ...(r['entries'] === undefined ? {} : { entries: list(r['entries'], 'setup.entries', text) }),
        found: found(), log: list(r['log'], 'setup.log', text),
      };
    default:
      throw new ModelError('setup.kind is not a known state');
  }
}

export function parseSetupState(value: unknown): SetupState {
  const r = asRecord(value, 'setup');
  const revision = r['revision'];
  if (typeof revision !== 'number' || !Number.isSafeInteger(revision) || revision < 0) {
    throw new ModelError('setup.revision is not a count');
  }
  const task = r['task'] === undefined ? 'set_up' : setupTask(r['task'], 'setup.task');
  return { revision, task, now: now(asRecord(r['now'], 'setup.now')) };
}

const GUIDE = 'https://github.com/SquashMerge/combine/blob/main/docs/install.md';
export const RELEASES_URL = 'https://github.com/SquashMerge/combine/releases';
export const LICENSE_URL = 'https://github.com/SquashMerge/combine/blob/main/LICENSE';

/** The parts of the guide that the pages send the user to, by their headings. */
export const GUIDE_PARTS = {
  start: '',
  herdrCore: '#herdr-core',
  service: '#macos-launchd',
  hosts: '#5-add-hosts',
  agents: '#register-the-mcp-server',
  upgrade: '#upgrading',
  byHand: '#1-install-combined-and-combine',
  remove: '#remove-combine-from-a-mac',
  data: '#delete-your-data-too',
} as const;
export type GuidePart = keyof typeof GUIDE_PARTS;

export const guideUrl = (part: GuidePart): string => `${GUIDE}${GUIDE_PARTS[part]}`;

const PART_OF: Readonly<Record<string, GuidePart>> = {
  core_not_found: 'herdrCore',
  core_not_in_reach: 'herdrCore',
  core_too_old: 'herdrCore',
  other_core: 'herdrCore',
  other_protocol: 'upgrade',
  hosts_file: 'hosts',
  service_loaded: 'service',
  service_disabled: 'service',
  switched_off: 'service',
};

/** Where the guide says more about what was found: the first thing it has a part for. */
export function guideFor(found: readonly Finding[], task: SetupTask = 'set_up'): GuidePart {
  // Its part on removing has each step by hand, whatever is in the way.
  if (task === 'remove') return 'remove';
  for (const { code } of found) {
    const part = Object.hasOwn(PART_OF, code) ? PART_OF[code] : undefined;
    if (part !== undefined) return part;
  }
  return task === 'update' ? 'upgrade' : 'start';
}

/** Whether version `a` is above version `b`, as `0.4.0` is above `0.3.12`. */
export function isAbove(a: string, b: string): boolean {
  const [x, y] = [a, b].map((version) => version.split('.').map(Number)) as [number[], number[]];
  const at = x.findIndex((part, index) => part !== y[index]);
  return at !== -1 && x[at]! > (y[at] ?? -1);
}

/** `text` as one word of a shell. */
export const shellWord = (word: string): string =>
  (/^[\w@%+=:,./-]+$/.test(word) ? word : `'${word.replaceAll("'", String.raw`'\''`)}'`);

/** The commands that let each agent use the installed `combine`, as docs/install.md has them. */
export function agentCommands(combine: string): { agent: string; command: string }[] {
  const program = shellWord(combine);
  return [
    { agent: 'Claude Code', command: `claude mcp add --scope user combine -- ${program} mcp` },
    { agent: 'Codex', command: `codex mcp add combine -- ${program} mcp` },
    { agent: 'OpenCode', command: `opencode mcp add --global combine -- ${program} mcp` },
    { agent: 'Antigravity', command: `agy mcp add combine ${program} mcp` },
  ];
}

/** The commands that take `combine` out of each agent's settings again, as the guide has them. OpenCode has none. */
export const AGENT_REMOVALS = [
  { agent: 'Claude Code', command: 'claude mcp remove --scope user combine' },
  { agent: 'Codex', command: 'codex mcp remove combine' },
  { agent: 'Antigravity', command: 'agy mcp remove combine' },
] as const;

/** The line that lets a shell find `combine` by its name. */
export function pathLine(combine: string): string {
  const folder = combine.slice(0, Math.max(combine.lastIndexOf('/'), 1));
  return `export PATH=${shellWord(folder)}:"$PATH"`;
}
