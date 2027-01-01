/** The agents' hidden test copies of pages, for the window that shows what an agent does in one (#563). */
import { ModelError, type HostId, type TermId, asRecord, parseHostId, parseTermId } from './ids';
import type { SpaceKey } from './space';

const STATES = ['loading', 'reading', 'working', 'waiting'] as const;
const KINDS = ['click', 'type', 'key', 'scroll', 'go', 'choose', 'wait'] as const;

export interface TestStep {
  /** From 1. */
  number: number;
  of: number;
  kind: (typeof KINDS)[number];
  /** What it is done to. */
  on: string | null;
  /** What is typed, chosen, pressed or waited for, or where it goes; null for what may be a secret. */
  text: string | null;
  characters: number | null;
}

export interface AgentTest {
  /** The copy's own number. */
  id: number;
  hostId: HostId;
  space: string;
  /** The agent's connection to its host: a further check of it is another test of the same agent. */
  agent: string;
  terminal: TermId | null;
  agentName: string;
  page: { kind: 'panel'; panel: string } | { kind: 'app'; url: string };
  title: string | null;
  /** The page's size, in the points that `clicked` is in. */
  width: number;
  height: number;
  state: (typeof STATES)[number];
  /** The newest step, also once the steps are over. */
  step: TestStep | null;
  clicked: { x: number; y: number } | null;
  /** When the last of this began, in milliseconds since 1970. */
  since: number;
}

/** Every test there is. Of two lists the one with the higher number is newer. */
export interface AgentTests {
  number: number;
  tests: readonly AgentTest[];
}

export interface TestPicture {
  /** What a picture that looks the same has too. */
  number: number;
  jpeg: Uint8Array<ArrayBuffer>;
}

function text(value: unknown): string {
  if (typeof value !== 'string') throw new ModelError('a text of an agent test must be a string');
  return value;
}
function number(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) throw new ModelError('a number of an agent test must be 0 or more');
  return value;
}
const maybe = <T>(value: unknown, parse: (value: unknown) => T): T | null => (value === null || value === undefined ? null : parse(value));
function oneOf<T extends string>(value: unknown, all: readonly T[]): T {
  const found = all.find((one) => one === value);
  if (found === undefined) throw new ModelError(`unknown word of an agent test: ${String(value)}`);
  return found;
}

function parseStep(value: unknown): TestStep {
  const step = asRecord(value, 'step of an agent test');
  return {
    number: number(step['number']), of: number(step['of']), kind: oneOf(step['kind'], KINDS),
    on: maybe(step['on'], text), text: maybe(step['text'], text), characters: maybe(step['characters'], number),
  };
}

function parseTest(value: unknown): AgentTest {
  const test = asRecord(value, 'agent test');
  const page = asRecord(test['page'], 'page of an agent test');
  return {
    id: number(test['id']), hostId: parseHostId(test['hostId']), space: text(test['space']), agent: text(test['agent']),
    terminal: maybe(test['terminal'], parseTermId), agentName: text(test['agentName']),
    page: oneOf(page['kind'], ['panel', 'app'] as const) === 'app'
      ? { kind: 'app', url: text(page['url']) } : { kind: 'panel', panel: text(page['panel']) },
    title: maybe(test['title'], text), width: number(test['width']), height: number(test['height']),
    state: oneOf(test['state'], STATES), step: maybe(test['step'], parseStep),
    clicked: maybe(test['clicked'], (at) => {
      const point = asRecord(at, 'place of a click');
      return { x: number(point['x']), y: number(point['y']) };
    }),
    since: number(test['since']),
  };
}

export function parseAgentTests(value: unknown): AgentTests {
  const list = asRecord(value, 'agent tests');
  if (!Array.isArray(list['tests'])) throw new ModelError('agent tests must be a list');
  return { number: number(list['number']), tests: list['tests'].map(parseTest) };
}

/** A picture as the app hands it over: its number in four bytes, the highest first, then its JPEG. Null when nothing is new. */
export function parseTestPicture(bytes: ArrayBuffer): TestPicture | null {
  if (bytes.byteLength <= 4) return null;
  return { number: new DataView(bytes).getUint32(0), jpeg: new Uint8Array(bytes, 4) };
}

/** Whether both are tests of one agent: of its connection, or from its terminal, when it has connected anew. */
export const ofSameAgent = (a: AgentTest, b: AgentTest): boolean =>
  a.hostId === b.hostId && (a.agent === b.agent || (a.terminal !== null && a.terminal === b.terminal));

/** The newest test of the agent that made `test`. */
export const newestOf = (tests: readonly AgentTest[], test: AgentTest): AgentTest | null =>
  tests.reduce<AgentTest | null>((newest, each) => (ofSameAgent(each, test) && (newest === null || each.id > newest.id) ? each : newest), null);

export const testsIn = (tests: readonly AgentTest[], { hostId, path }: SpaceKey): AgentTest[] =>
  tests.filter((test) => test.hostId === hostId && test.space === path);

/** What is tested, as the window's title has it. */
export const pageName = ({ page, title }: AgentTest): string =>
  page.kind === 'app' ? page.url : title !== null && title.trim() !== '' ? title : page.panel;

const quoted = (words: string): string => `“${words}”`;

/** What a step does, in words that follow "Step 2 of 5:". */
export function stepWords({ kind, on, text: what, characters }: TestStep): string {
  const at = on === null ? '' : ` ${quoted(on)}`;
  const into = on === null ? '' : ` in${at}`;
  switch (kind) {
    case 'click':
      return on === null ? 'clicks' : `clicks${at}`;
    case 'type':
      if (what === '') return `empties${on === null ? ' the field' : at}`;
      return `types ${what === null ? `${characters ?? 0} ${characters === 1 ? 'character' : 'characters'}` : quoted(what)}${into}`;
    case 'key':
      return `presses ${what ?? 'a key'}`;
    case 'scroll':
      return 'scrolls';
    case 'go':
      return `goes to ${what ?? 'another path'}`;
    case 'choose':
      return `chooses ${what === null ? 'a value' : quoted(what)}${into}`;
    case 'wait':
      return what === null ? 'waits' : `waits for ${quoted(what)}`;
  }
}

/** How long something takes by now, as `8 s` or `3 min`. */
export function lasting(since: number, now: number): string {
  const seconds = Math.max(0, Math.floor((now - since) / 1000));
  return seconds < 60 ? `${seconds} s` : `${Math.floor(seconds / 60)} min`;
}
