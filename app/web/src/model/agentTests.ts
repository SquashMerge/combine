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
  /** The app's connection to the host, and the agent's own within it: a host that starts anew counts from 1 again. */
  connection: string;
  agent: string;
  terminal: TermId | null;
  agentName: string;
  page: { kind: 'panel'; panel: string } | { kind: 'app'; url: string };
  title: string | null;
  /** The page's size, in the points that `clicked` is in. */
  width: number;
  height: number;
  /** Whether the page itself is under the window that watches it, to be seen through a hole. */
  live: boolean;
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

/** Where a test is shown, in the pixels of Combine's own page. */
export interface TestPlace {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** As large as a page of this size gets in `room`, in its middle, and never larger than it is. */
export function fitted(room: TestPlace, page: { width: number; height: number }): TestPlace {
  const scale = Math.min(1, room.width / page.width, room.height / page.height);
  const [width, height] = [page.width * scale, page.height * scale];
  return { x: room.x + (room.width - width) / 2, y: room.y + (room.height - height) / 2, width, height };
}

const LOOKS = ['same', 'picture', 'nothing', 'over'] as const;

/** What came of a look at a test. */
export interface TestLook {
  /** `same` also when it is too early, `nothing` when none could be taken, and `over` once the test is. */
  kind: (typeof LOOKS)[number];
  /** For how many milliseconds there is no other. */
  again: number;
  picture: TestPicture | null;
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

function flag(value: unknown): boolean {
  if (typeof value !== 'boolean') throw new ModelError('a flag of an agent test must be true or false');
  return value;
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
    id: number(test['id']), hostId: parseHostId(test['hostId']), space: text(test['space']),
    connection: text(test['connection']), agent: text(test['agent']),
    terminal: maybe(test['terminal'], parseTermId), agentName: text(test['agentName']),
    page: oneOf(page['kind'], ['panel', 'app'] as const) === 'app'
      ? { kind: 'app', url: text(page['url']) } : { kind: 'panel', panel: text(page['panel']) },
    title: maybe(test['title'], text), width: number(test['width']), height: number(test['height']), live: flag(test['live']),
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

/** As the app hands it over: what came of it in one byte, `again` in four, the highest first, and of a picture its number in four and its JPEG. */
export function parseTestLook(bytes: ArrayBuffer): TestLook {
  const view = new DataView(bytes);
  const kind = bytes.byteLength < 5 ? undefined : LOOKS[view.getUint8(0)];
  if (kind === undefined || (kind === 'picture') !== bytes.byteLength > 9) throw new ModelError('a look at an agent test has another form');
  const picture = kind === 'picture' ? { number: view.getUint32(5), jpeg: new Uint8Array(bytes, 9) } : null;
  return { kind, again: view.getUint32(1), picture };
}

/** Whether both are tests of one agent: from its terminal, or where one isn't known of its connection, which only this app's own tells apart. */
export const ofSameAgent = (a: AgentTest, b: AgentTest): boolean =>
  a.hostId === b.hostId && (a.terminal !== null && b.terminal !== null
    ? a.terminal === b.terminal : a.connection === b.connection && a.agent === b.agent);

export const newest = (tests: readonly AgentTest[]): AgentTest | null =>
  tests.reduce<AgentTest | null>((last, each) => (last === null || each.id > last.id ? each : last), null);

/** What the window shows from now on: the chosen test for as long as it lives, and then its agent's newest. */
export const goesOnWith = (tests: readonly AgentTest[], chosen: AgentTest): AgentTest | null =>
  tests.find(({ id }) => id === chosen.id) ?? newest(tests.filter((each) => ofSameAgent(each, chosen)));

export const testsIn = (tests: readonly AgentTest[], { hostId, path }: SpaceKey): AgentTest[] =>
  tests.filter((test) => test.hostId === hostId && test.space === path);

/** What is tested, as the window's title has it. */
export const pageName = ({ page, title }: AgentTest): string =>
  page.kind === 'app' ? page.url : title !== null && title.trim() !== '' ? title : page.panel;

/** In marks that keep the direction of a page's words from the rest of the line, as `<bdi>` does, also where they have such marks. */
const quoted = (words: string): string => `“\u2068${words.replace(/[\u2066-\u2069]/g, '')}\u2069”`;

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
