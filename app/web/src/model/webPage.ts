import { type AppState, parseAppState } from './appUrls';
import { asRecord, ModelError, parseHostId, type HostId } from './ids';

/** The web panel a page belongs to. */
export interface PageRef {
  hostId: HostId;
  space: string;
  panel: string;
}

export interface OpenedPage extends PageRef {
  opened: number;
}

/** Where a page is drawn, in CSS pixels of Combine's page. `under`: below it, since something of Combine's is over the tile. */
export interface PagePlace {
  x: number;
  y: number;
  width: number;
  height: number;
  under: boolean;
}

/** What a page is told of Combine's look: its script and style sheets get these names, and no others. */
export interface PageTheme {
  light: boolean;
  /** Hex colours, and those Combine has when it is dark instead of light, or the other way round. */
  colors: Readonly<Record<string, string>>;
  other: Readonly<Record<string, string>>;
}

/** What the user decides about a page: `version` is the one they were shown. */
export type PageDecision = { type: 'approve'; version: string; changes: boolean } | { type: 'revoke' };

const LEVELS = ['debug', 'log', 'info', 'warn', 'error', 'refused'] as const;

/** One line of a page's console; `refused` is Combine's word on something the page may not do. */
export interface PageConsoleLine {
  level: (typeof LEVELS)[number];
  text: string;
  source: string | null;
  line: number | null;
}

/** Why a page shows nothing. */
export type PageProblem =
  | { type: 'not_supported'; why: { type: 'platform' } | { type: 'system'; needs: number; has: number } }
  | { type: 'not_enforced'; text: string }
  /** It took too long to start, so it wasn't loaded. */
  | { type: 'slow' }
  | { type: 'page'; text: string };

/** Every text in these comes from the page or its host, and is drawn as plain text only. */
export type PageEvent =
  | { type: 'waiting' }
  | { type: 'not_allowed' }
  /** `hosts` are the sites this version may reach, once its host has named them. `unsandboxed`: WebKit's own sandbox isn't there for it. */
  | { type: 'loaded'; version: string; hosts?: readonly string[]; unsandboxed?: true }
  /** `view` is the view it loads in, once there is one. */
  | { type: 'loading'; version: string; hosts?: readonly string[]; view?: number }
  /** A newer version waits, since the page is in use. */
  | { type: 'newer'; version: string }
  /** The version shown is the newest again. */
  | { type: 'not_newer' }
  | { type: 'failed'; problem: PageProblem }
  | { type: 'title'; title: string }
  | { type: 'console'; line: PageConsoleLine }
  | { type: 'link'; address: string }
  | { type: 'crashed' }
  | { type: 'cleared' }
  | { type: 'hangs'; hangs: boolean }
  /** The user pressed the page, or left it by the keyboard. */
  | { type: 'pressed' }
  | { type: 'left' }
  /** What the user decided holds, or why it doesn't. */
  | { type: 'decided'; problem: string | null }
  /** The agent that uses the page, by its terminal's name, or none any more. */
  | { type: 'driven'; agent: string | null }
  /** Whether the host can't say just now if the plugin's page shown may run. It stays as it was. */
  | { type: 'unsettled'; unsettled: boolean }
  /** The page wants to select something, or to clear a key, just after the user's input in it. The view and
   * `call` name what is answered. */
  | { type: 'select'; by: PageAsker; call: number; key: string; valueJson: string | null }
  /** The page wants its panel's loader run, just after the user's input in it. */
  | { type: 'refresh'; by: PageAsker }
  /** The page wants to fill the user's request box about its panel, just after the user's input in it. */
  | { type: 'ask'; by: PageAsker; call: number; label: string; text: string }
  /** Another document is in the page's view, which the page may have loaded itself. */
  | { type: 'document'; view: number; document: number }
  /** Of an app URL's page only. */
  | { type: 'app'; app: AppState };

/** Who wants something for the user's input: which document of which view, in which watch of a space. */
export interface PageAsker {
  view: number;
  document: number;
  watch: number;
}

/** Why what a page wanted came to nothing, for its script. */
export interface Undone {
  why: 'refused' | 'dropped' | 'busy' | 'offline' | 'unknown';
  text: string;
}

export interface WebPageEvent extends OpenedPage {
  event: PageEvent;
}

function text(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

function count(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new ModelError(`${what} must be a whole number`);
  }
  return value;
}

function parseAsker(value: unknown): PageAsker {
  const by = asRecord(value, 'who asks in a web page');
  return {
    view: count(by['view'], 'web page view'), document: count(by['document'], 'web page document'), watch: count(by['watch'], 'web page watch'),
  };
}

function parseProblem(value: unknown): PageProblem {
  const problem = asRecord(value, 'web page problem');
  const type = problem['type'];
  if (type === 'not_enforced' || type === 'page') {
    return { type, text: text(problem['text'], 'web page problem text') };
  }
  if (type === 'slow') return { type };
  if (type === 'not_supported') {
    const why = asRecord(problem['why'], 'web page support');
    if (why['type'] === 'platform') return { type, why: { type: 'platform' } };
    if (why['type'] === 'system') {
      const needs = count(why['needs'], 'web page system');
      return { type, why: { type: 'system', needs, has: count(why['has'], 'web page system') } };
    }
  }
  throw new ModelError('unknown web page problem');
}

function parseLine(value: unknown): PageConsoleLine {
  const line = asRecord(value, 'web page console line');
  const level = LEVELS.find((known) => known === line['level']);
  if (level === undefined) throw new ModelError('unknown web page console level');
  const { source, line: at } = line;
  return {
    level,
    text: text(line['text'], 'web page console text'),
    source: source === null ? null : text(source, 'web page console source'),
    line: at === null ? null : count(at, 'web page console line'),
  };
}

function parseEvent(value: unknown): PageEvent {
  const event = asRecord(value, 'web page event');
  const type = event['type'];
  switch (type) {
    case 'waiting':
    case 'not_allowed':
    case 'not_newer':
    case 'crashed':
    case 'cleared':
    case 'pressed':
    case 'left':
      return { type };
    case 'refresh':
      return { type, by: parseAsker(event['by']) };
    case 'document':
      return { type, view: count(event['view'], 'web page view'), document: count(event['document'], 'web page document') };
    case 'select': {
      const value = event['valueJson'];
      return {
        type, by: parseAsker(event['by']), call: count(event['call'], 'web page call'),
        key: text(event['key'], 'web page selection key'), valueJson: value === null ? null : text(value, 'web page selection'),
      };
    }
    case 'ask':
      return {
        type, by: parseAsker(event['by']), call: count(event['call'], 'web page call'),
        label: text(event['label'], 'web page label'), text: text(event['text'], 'web page text'),
      };
    case 'loading':
    case 'loaded': {
      const version = text(event['version'], 'web page version');
      const { hosts, unsandboxed } = event;
      if (hosts !== undefined && !Array.isArray(hosts)) throw new ModelError('web page sites must be a list');
      if (unsandboxed !== undefined && typeof unsandboxed !== 'boolean') throw new ModelError('web page unsandboxed must be a boolean');
      const sites = hosts === undefined ? {} : { hosts: hosts.map((host) => text(host, 'web page site')) };
      if (type === 'loaded') return unsandboxed === true ? { type, version, ...sites, unsandboxed } : { type, version, ...sites };
      const view = event['view'] === undefined ? {} : { view: count(event['view'], 'web page view') };
      return { type, version, ...sites, ...view };
    }
    case 'driven': {
      const agent = event['agent'];
      return { type, agent: agent === null ? null : text(agent, 'web page agent') };
    }
    case 'newer':
      return { type, version: text(event['version'], 'web page version') };
    case 'failed':
      return { type, problem: parseProblem(event['problem']) };
    case 'title':
      return { type, title: text(event['title'], 'web page title') };
    case 'console':
      return { type, line: parseLine(event['line']) };
    case 'hangs':
      if (typeof event['hangs'] !== 'boolean') throw new ModelError('web page hangs must be a boolean');
      return { type, hangs: event['hangs'] };
    case 'unsettled':
      if (typeof event['unsettled'] !== 'boolean') throw new ModelError('web page unsettled must be a boolean');
      return { type, unsettled: event['unsettled'] };
    case 'decided':
      return { type, problem: event['problem'] === null ? null : text(event['problem'], 'web page decision') };
    case 'app':
      return { type, app: parseAppState(event['app']) };
    case 'link':
      return { type, address: text(event['address'], 'web page link') };
    default:
      throw new ModelError('unknown web page event');
  }
}

/** Parses a `web-page` payload. */
export function parseWebPageEvent(value: unknown): WebPageEvent {
  const record = asRecord(value, 'web page event');
  return {
    hostId: parseHostId(record['hostId']),
    space: text(record['space'], 'web page space'),
    panel: text(record['panel'], 'web page panel'),
    opened: count(record['opened'], 'web page number'),
    event: parseEvent(record['event']),
  };
}
