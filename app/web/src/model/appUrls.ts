/** A space's app URLs (#520): running apps shown as fixed tabs before its web pages, and what is said of one. */
import { asRecord, type DecimalU64, type HostId, ModelError, parseDecimalU64, parseHostId } from './ids';
import type { WebEntry } from './webPanel';

export const APP_URLS_MAX = 8;
/** What the panel of a page starts with when it is an app URL's, as in the app (`pages/apps.rs`). A panel's
 * ID is a folder's name, so none has a slash. */
const APP_PANEL = 'app/';

export interface AppUrl {
  name: string;
  url: string;
  /** Further ports the app uses, such as its API's. */
  ports: readonly number[];
}

export interface AppUrlEntry extends AppUrl {
  /** It may open; else it waits for the user's click. */
  allowed: boolean;
}

export type AppUrlsEvent =
  | { kind: 'list'; hostId: HostId; space: string; urls: readonly AppUrlEntry[]; problem: string | null }
  | { kind: 'saved'; hostId: HostId; request: DecimalU64; approved: boolean }
  | { kind: 'approved'; hostId: HostId; request: DecimalU64 }
  | { kind: 'error'; hostId: HostId; request: DecimalU64; code: string; message: string }
  | { kind: 'disconnected'; hostId: HostId };

/** What only an app URL's page says of itself. */
export type AppState =
  | { type: 'nobody_answers' }
  | { type: 'port_taken'; port: number; by: string | null }
  /** `stays` when it isn't open any more, but keeps the port until Combine quits. */
  | { type: 'port_of_host'; port: number; hostId: HostId; stays: boolean }
  | { type: 'port_not_allowed'; port: number }
  | { type: 'removed' }
  | { type: 'not_approved' }
  | { type: 'certificate' }
  | { type: 'failed'; text: string }
  | { type: 'at'; address: string; back: boolean; forward: boolean };

/** Where an app's page is. */
export type AppPlace = Omit<Extract<AppState, { type: 'at' }>, 'type'>;
/** Why an app URL shows nothing. */
export type AppTrouble = Exclude<AppState, { type: 'at' }>;

export const appPanel = (url: string): string => `${APP_PANEL}${url}`;
export const isAppPanel = (panel: string): boolean => panel.startsWith(APP_PANEL);
export const urlOfPanel = (panel: string): string => panel.slice(APP_PANEL.length);

function text(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

function flag(value: unknown, what: string): boolean {
  if (typeof value !== 'boolean') throw new ModelError(`${what} must be a boolean`);
  return value;
}

function port(value: unknown): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 1 || value > 65_535) {
    throw new ModelError('app URL port must be a number from 1 to 65535');
  }
  return value;
}

function parseEntry(value: unknown): AppUrlEntry {
  const entry = asRecord(value, 'app URL');
  if (!Array.isArray(entry['ports'])) throw new ModelError('app URL ports must be a list');
  return {
    name: text(entry['name'], 'app URL name'),
    url: text(entry['url'], 'app URL address'),
    ports: entry['ports'].map(port),
    allowed: flag(entry['allowed'], 'app URL allowed'),
  };
}

/** Parses an `app-urls` payload. */
export function parseAppUrlsEvent(value: unknown): AppUrlsEvent {
  const event = asRecord(value, 'app URLs event');
  const hostId = parseHostId(event['hostId']);
  const { kind } = event;
  switch (kind) {
    case 'list':
      if (!Array.isArray(event['urls']) || event['urls'].length > APP_URLS_MAX) throw new ModelError('app URLs must be a short list');
      return {
        kind, hostId, space: text(event['space'], 'app URLs space'), urls: event['urls'].map(parseEntry),
        problem: event['problem'] === null ? null : text(event['problem'], 'app URLs problem'),
      };
    case 'saved':
      return { kind, hostId, request: parseDecimalU64(event['request']), approved: flag(event['approved'], 'app URLs approved') };
    case 'approved':
      return { kind, hostId, request: parseDecimalU64(event['request']) };
    case 'error':
      return {
        kind, hostId, request: parseDecimalU64(event['request']), code: text(event['code'], 'app URLs error'),
        message: text(event['message'], 'app URLs error'),
      };
    case 'disconnected':
      return { kind, hostId };
    default:
      throw new ModelError('unknown app URLs event');
  }
}

/** Parses the state in a `web-page` event of an app URL's page. */
export function parseAppState(value: unknown): AppState {
  const state = asRecord(value, 'app URL state');
  const { type } = state;
  switch (type) {
    case 'nobody_answers':
    case 'removed':
    case 'not_approved':
    case 'certificate':
      return { type };
    case 'port_taken':
      return { type, port: port(state['port']), by: state['by'] === null ? null : text(state['by'], 'app URL port holder') };
    case 'port_of_host':
      return { type, port: port(state['port']), hostId: parseHostId(state['hostId']), stays: flag(state['stays'], 'app URL port that stays') };
    case 'port_not_allowed':
      return { type, port: port(state['port']) };
    case 'failed':
      return { type, text: text(state['text'], 'app URL failure') };
    case 'at':
      return {
        type, address: text(state['address'], 'app URL page address'),
        back: flag(state['back'], 'app URL back'), forward: flag(state['forward'], 'app URL forward'),
      };
    default:
      throw new ModelError('unknown app URL state');
  }
}

/** The address without its scheme and an empty path: "localhost:3000". */
export const shortAddress = (url: string): string => url.replace(/^https?:\/\//, '').replace(/\/$/, '');

/** Every port of the host the app is reached on, its own first. */
export function portsOf({ url, ports }: AppUrl): number[] {
  const own = /^(https?):\/\/(?:\[[^\]]*\]|[^:/?]*)(?::(\d+))?/.exec(url);
  const first = own?.[2] === undefined ? (own?.[1] === 'https' ? 443 : 80) : Number(own[2]);
  return [first, ...ports];
}

/** Whether two addresses are one, however they are written. */
export function sameAddress(a: string, b: string): boolean {
  // The path is compared as it is written, as the host does: a browser would take "/./" out.
  const parts = (address: string): string | null => {
    const [, origin, path] = /^([a-z]+:\/\/[^/?]*)(.*)$/i.exec(address) ?? [];
    if (origin === undefined || path === undefined || !URL.canParse(origin)) return null;
    return new URL(origin).origin + (path.startsWith('/') ? path : `/${path}`);
  };
  return a === b || (parts(a) !== null && parts(a) === parts(b));
}

/** What an open page depends on: with another one it starts anew. */
export const grantOf = ({ url, ports }: AppUrl): string => [url, ...ports].join(' +');

export type TroubleOffer = 'retry' | 'instead' | null;

/** What the user calls the computer they look from. */
export type Here = 'Mac' | 'computer';

/** What stands in the page's place, and what may be done about it. */
export function troubleText(trouble: AppTrouble, url: string, host: string, here: Here, nameOf: (hostId: HostId) => string): { text: string; detail: string | null; offer: TroubleOffer } {
  const say = (words: string, offer: TroubleOffer = null, detail: string | null = null) => ({ text: words, detail, offer });
  switch (trouble.type) {
    case 'nobody_answers':
      return say(`Nothing is answering on ${shortAddress(url)} on ${host}.`, 'retry', 'The page opens by itself once the app runs.');
    case 'port_taken':
      return say(
        `${trouble.by ?? 'Another program'} on this ${here} already uses port ${trouble.port}, which this page needs.`, 'retry',
        'The page opens by itself once the port is free.',
      );
    case 'port_of_host':
      if (trouble.stays) return say(`Port ${trouble.port} stays with the app on ${nameOf(trouble.hostId)} until you quit Combine.`);
      return say(
        `Port ${trouble.port} on this ${here} is in use for an app on ${nameOf(trouble.hostId)}. Only one of the two can be open at a time.`, 'instead',
      );
    case 'port_not_allowed':
      return say(`This ${here} doesn't let Combine use port ${trouble.port}. Run the app on a port from 1024 on.`, 'retry');
    case 'removed':
      return say("This address isn't in the space's settings any more.");
    case 'not_approved':
      return say('This address waits for you to allow it.');
    case 'certificate':
      return say(`This ${here} doesn't trust the app's certificate. Combine can't open such an address yet; use http instead.`, 'retry');
    case 'failed':
      return say("The page couldn't be opened.", 'retry', trouble.text);
  }
}

/** The strip's entries of the app URLs, in the order the settings have them. They have no close button. */
export const appEntries = (urls: readonly AppUrlEntry[], host: string | null): WebEntry[] => urls.map(({ name, url, allowed }) => ({
  kind: 'app', id: appPanel(url), name, host, state: allowed ? 'ready' : 'asks', closable: false,
}));

/** Reads the further ports as the user types them; null when that isn't a list of ports. */
export function readPorts(typed: string): number[] | null {
  const words = typed.split(/[\s,]+/).filter((word) => word !== '');
  const ports = words.map((word) => (/^\d{1,5}$/.test(word) ? Number(word) : 0));
  return ports.every((one) => one >= 1 && one <= 65_535) ? [...new Set(ports)] : null;
}

/** An address as typed: "3000" and "localhost:3000" are taken for what they mean. */
export function readAddress(typed: string): string {
  const words = typed.trim();
  if (/^\d{1,5}$/.test(words)) return `http://localhost:${words}/`;
  return words === '' || /^[a-z][a-z0-9+.-]*:\/\//i.test(words) ? words : `http://${words}`;
}
