import { type HostsSnapshot, type HostView, type SpaceView, isLive } from './hosts';
import {
  type DecimalU64, type HostId, type TermId, ModelError, asRecord,
  parseDecimalU64, parseHostId, parseTermId,
} from './ids';
import { type ActionSession, sameSession } from './terminalActions';

export interface ManagementTarget {
  hostId: HostId;
  expected: ActionSession & { instance: string };
}

export function managementTarget(host: HostView | undefined): ManagementTarget | null {
  if (host?.hostId == null || !isLive(host) || host.backend?.id !== 'herdr-core'
      || !host.backend.instance) return null;
  return {
    hostId: host.hostId,
    expected: { connectionNumber: host.connectionNumber, instance: host.backend.instance },
  };
}

export function managementTargetIsCurrent(snapshot: HostsSnapshot | null, target: ManagementTarget): boolean {
  const current = managementTarget(snapshot?.hosts.find((host) => host.hostId === target.hostId));
  return current !== null && sameSession(current.expected, target.expected);
}

export interface ManagedSpace {
  id: string;
  name: string;
  folder: string;
}

export interface RemainingSession {
  id: TermId;
  created_ms: DecimalU64;
  name: string;
  outcome: 'failed' | 'unknown' | 'not_attempted';
}

export type ManagementRead =
  | { type: 'inventory' }
  | { type: 'browse'; path: string }
  | { type: 'preview_close' | 'inspect_space'; space: string }
  | { type: 'check_end_recovery' | 'preview_end_recovery'; terminal: TermId; created_ms: DecimalU64 };

export type ManagementWrite =
  | { type: 'create'; folder: string; name: string }
  | { type: 'rename'; space: string; name: string }
  | { type: 'close' | 'start_shell'; space: string; offer: DecimalU64 };
type ConfirmEndRecovery = { type: 'confirm_end_recovery'; terminal: TermId; folder: string; offer: DecimalU64 };
export type ManagementOp = ManagementRead | ManagementWrite | ConfirmEndRecovery;

export function isManagementWrite(op: ManagementOp): op is ManagementWrite | ConfirmEndRecovery {
  return op.type === 'create' || op.type === 'rename' || op.type === 'close' || op.type === 'start_shell' || op.type === 'confirm_end_recovery';
}

export interface PreviewTerminal {
  id: TermId;
  name: string;
  attention: 'working' | 'blocked' | null;
}

export interface DependentTerminal {
  terminal: PreviewTerminal;
  space_name: string;
}

export type ManagementResult =
  | { type: 'inventory'; spaces: ManagedSpace[] }
  | { type: 'directory'; path: string; parent: string | null; entries: { name: string; path: string }[]; truncated: boolean }
  | { type: 'created' | 'shell_started'; space: ManagedSpace; terminal: TermId }
  | { type: 'close_preview'; space: ManagedSpace; offer: DecimalU64; terminals: PreviewTerminal[]; dependents: DependentTerminal[] }
  | { type: 'closed'; space: ManagedSpace; ended_count: number }
  | { type: 'space_inspection'; space: ManagedSpace; empty: boolean; offer: DecimalU64 | null }
  | { type: 'end_recovery'; terminal: TermId; created_ms: DecimalU64; current: boolean }
  | { type: 'end_recovery_preview'; terminal: TermId; offer: DecimalU64; dependents: DependentTerminal[] }
  | { type: 'end_recovery_result'; terminal: TermId; ended: boolean }
  | { type: 'renamed'; space: ManagedSpace }
  | { type: 'rename_incomplete'; space: ManagedSpace; message: string }
  | { type: 'refused'; code: string; message: string }
  | { type: 'commit_unknown'; space: ManagedSpace; message: string }
  | { type: 'create_incomplete' | 'start_shell_incomplete'; space: ManagedSpace; shell: 'not_started' | 'unknown'; message: string }
  | { type: 'close_incomplete'; space: ManagedSpace; ended_count: number; remaining: RemainingSession[]; message: string };

export class ManagementFailure extends Error {
  constructor(readonly code: string, readonly effect: 'not_sent' | 'unknown', message: string) {
    super(message);
    this.name = 'ManagementFailure';
  }
}

function invalid(what: string): never {
  throw new ModelError(`Invalid space management ${what}`);
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : invalid('text');
}

export function isManagementDirectory(path: string): boolean {
  return path.startsWith('/') && !path.includes('\0') && new TextEncoder().encode(path).length <= 4096;
}

/** What a browse may ask for: also `~` and `~/…`, which the host reads as its own user's home folder. */
export function isBrowsePath(path: string): boolean {
  return isManagementDirectory(path) || ((path === '~' || path.startsWith('~/')) && isManagementDirectory(`/${path}`));
}

function directoryPath(value: unknown): string {
  const path = text(value);
  return isManagementDirectory(path) ? path : invalid('directory path');
}

function bool(value: unknown): boolean {
  return typeof value === 'boolean' ? value : invalid('flag');
}

function count(value: unknown): number {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= 0xffffffff
    ? value : invalid('count');
}

type Row = Record<string, unknown>;
const REFUSALS = new Set([
  'unsupported_host', 'host_changed', 'layout_missing', 'layout_unreadable', 'invalid_directory',
  'invalid_name', 'unknown_space', 'ambiguous_ownership', 'stale_preview', 'stale_empty_check',
  'unverified_dependencies', 'dependencies_changed', 'recovery_not_watched',
  'space_not_empty', 'layout_conflict', 'busy', 'limit', 'unavailable',
]);

function rows<T>(value: unknown, parse: (row: Row) => T, key: (item: T) => string): T[] {
  if (!Array.isArray(value)) return invalid('list');
  const parsed = value.map((item) => parse(asRecord(item, 'space management list item')));
  if (new Set(parsed.map(key)).size !== parsed.length) return invalid('duplicate list item');
  return parsed;
}

function space(row: Row): ManagedSpace {
  const id = text(row['id']);
  if (id === '') return invalid('space ID');
  return { id, name: text(row['name']), folder: text(row['folder']) };
}

function previewTerminal(row: Row): PreviewTerminal {
  const attention = row['attention'];
  if (attention !== null && attention !== 'working' && attention !== 'blocked') return invalid('attention');
  return { id: parseTermId(row['id']), name: text(row['name']), attention };
}

function dependents(value: unknown): DependentTerminal[] {
  return rows(value, (row) => ({
    terminal: previewTerminal(asRecord(row['terminal'], 'dependent terminal')),
    space_name: text(row['space_name']),
  }), (item) => item.terminal.id);
}

export function parseManagementFailure(value: unknown): ManagementFailure {
  const row = asRecord(value, 'space management failure');
  const effect = row['effect'];
  if (effect !== 'not_sent' && effect !== 'unknown') return invalid('failure effect');
  return new ManagementFailure(text(row['code']), effect, text(row['message']));
}

export function managementReplyIdentity(row: Row) {
  return {
    hostId: parseHostId(row['hostId']),
    connectionNumber: parseDecimalU64(row['connectionNumber']),
    request: parseDecimalU64(row['request']),
  };
}

export function parseManagementResult(value: unknown, op: ManagementOp): ManagementResult {
  const row = asRecord(value, 'space management result');
  const type = row['type'];
  const targetSpace = () => {
    const result = space(asRecord(row['space'], 'herdr space'));
    if (('space' in op && op.space !== result.id)
        || (op.type === 'create' && op.folder !== directoryPath(result.folder))) {
      return invalid('space identity');
    }
    return result;
  };
  switch (type) {
    case 'refused': {
      const code = text(row['code']);
      if (!REFUSALS.has(code)) break;
      return { type, code, message: text(row['message']) };
    }
    case 'inventory':
      if (op.type !== 'inventory') break;
      return { type, spaces: rows(row['spaces'], space, (item) => item.id) };
    case 'directory':
      // The host says what `~` is there; every other path comes back as it was sent.
      if (op.type !== 'browse' || (row['path'] !== op.path && isManagementDirectory(op.path))) break;
      return {
        type, path: directoryPath(row['path']),
        parent: row['parent'] === null ? null : directoryPath(row['parent']),
        entries: rows(row['entries'], (entry) => ({
          name: text(entry['name']), path: directoryPath(entry['path']),
        }), (entry) => entry.path),
        truncated: bool(row['truncated']),
      };
    case 'created':
    case 'shell_started': {
      if (op.type !== (type === 'created' ? 'create' : 'start_shell')) break;
      const space = targetSpace();
      if (type === 'shell_started') directoryPath(space.folder);
      return { type, space, terminal: parseTermId(row['terminal']) };
    }
    case 'renamed':
      if (op.type !== 'rename') break;
      return { type, space: targetSpace() };
    case 'rename_incomplete':
      if (op.type !== 'rename') break;
      return { type, space: targetSpace(), message: text(row['message']) };
    case 'close_preview': {
      if (op.type !== 'preview_close') break;
      const terminals = rows(row['terminals'], previewTerminal, (item) => item.id);
      const extra = dependents(row['dependents']);
      const inSpace = new Set(terminals.map((terminal) => terminal.id));
      if (extra.some(({ terminal }) => inSpace.has(terminal.id))) break;
      return {
        type, space: targetSpace(), offer: parseDecimalU64(row['offer']),
        terminals, dependents: extra,
      };
    }
    case 'closed':
      if (op.type !== 'close') break;
      return { type, space: targetSpace(), ended_count: count(row['ended_count']) };
    case 'space_inspection': {
      if (op.type !== 'inspect_space') break;
      const empty = bool(row['empty']);
      const offer = row['offer'] === null ? null : parseDecimalU64(row['offer']);
      if (empty !== (offer !== null)) break;
      const space = targetSpace();
      if (offer !== null) directoryPath(space.folder);
      return { type, space, empty, offer };
    }
    case 'end_recovery':
      if (op.type !== 'check_end_recovery' || row['terminal'] !== op.terminal || row['created_ms'] !== op.created_ms) break;
      return { type, terminal: op.terminal, created_ms: op.created_ms, current: bool(row['current']) };
    case 'end_recovery_preview': {
      if (op.type !== 'preview_end_recovery' || row['terminal'] !== op.terminal) break;
      const extra = dependents(row['dependents']);
      if (extra.some(({ terminal }) => terminal.id === op.terminal)) break;
      return { type, terminal: op.terminal, offer: parseDecimalU64(row['offer']), dependents: extra };
    }
    case 'end_recovery_result':
      if (op.type !== 'confirm_end_recovery' || row['terminal'] !== op.terminal) break;
      return { type, terminal: op.terminal, ended: bool(row['ended']) };
    case 'commit_unknown':
      if (op.type !== 'create' && op.type !== 'close' && op.type !== 'rename') break;
      return { type, space: targetSpace(), message: text(row['message']) };
    case 'create_incomplete':
    case 'start_shell_incomplete': {
      if (op.type !== (type === 'create_incomplete' ? 'create' : 'start_shell')) break;
      const shell = row['shell'];
      if (shell !== 'not_started' && shell !== 'unknown') break;
      return { type, space: targetSpace(), shell, message: text(row['message']) };
    }
    case 'close_incomplete':
      if (op.type !== 'close') break;
      return {
        type, space: targetSpace(), ended_count: count(row['ended_count']), message: text(row['message']),
        remaining: rows(row['remaining'], (item) => {
          const outcome = item['outcome'];
          const created_ms = parseDecimalU64(item['created_ms']);
          if ((outcome !== 'failed' && outcome !== 'unknown' && outcome !== 'not_attempted')
              || created_ms === '0') return invalid('remaining session');
          return { id: parseTermId(item['id']), created_ms, name: text(item['name']), outcome } as const;
        }, (item) => item.id),
      };
  }
  return invalid('result for this operation');
}

/** What ends a space of the rail, by what herdr has for it. */
export type SpaceEnd =
  | { kind: 'close'; space: ManagedSpace }
  /** Several herdr spaces share the folder: the user chooses one in Manage. */
  | { kind: 'several' }
  /** herdr has none, and nothing runs: its finished terminals alone keep the row. */
  | { kind: 'remove' }
  /** herdr has none, and something runs. */
  | { kind: 'running' };

/** The herdr spaces that a row's terminals name. */
export const herdrIdsOf = (row: SpaceView): string[] => [...new Set(row.terminals.flatMap((terminal) => terminal.herdrSpace ?? []))];

/** Whether a row that stood for one of `began` names only others now. One that names none doesn't say. */
export function standsForAnother(row: SpaceView, began: readonly string[]): boolean {
  const now = herdrIdsOf(row);
  return began.length > 0 && now.length > 0 && !now.some((id) => began.includes(id));
}

/**
 * The rail's rows are folders and herdr's spaces have IDs of their own. A terminal names its herdr
 * space; one that no listed terminal names is taken for the row of its folder.
 */
export function spaceEnd(host: HostView, row: SpaceView, spaces: readonly ManagedSpace[]): SpaceEnd {
  const here = new Set(herdrIdsOf(row));
  const elsewhere = new Set(host.spaces.filter((other) => other.key.path !== row.key.path).flatMap(herdrIdsOf));
  const own = spaces.filter(({ id, folder }) => here.has(id)
    || (!elsewhere.has(id) && (folder.replace(/(.)\/+$/, '$1')) === row.key.path));
  if (own.length > 1) return { kind: 'several' };
  if (own[0] !== undefined) return { kind: 'close', space: own[0] };
  return { kind: row.terminals.some((terminal) => terminal.state !== 'exited') ? 'running' : 'remove' };
}

export const ANOTHER_SPACE = 'Its row stands for another herdr space now';

/**
 * The herdr space that the name of a row is for, or why there is none. `began` is what the row named
 * as the edit began, or the space it was for then; empty when nothing has said so yet. This alone
 * chooses it: for a menu, as the edit begins, and again before the name is sent.
 */
export function nameTarget(
  host: HostView, row: SpaceView, spaces: readonly ManagedSpace[], began: readonly string[],
): { space: ManagedSpace } | { reason: string } {
  if (standsForAnother(row, began)) return { reason: ANOTHER_SPACE };
  const end = spaceEnd(host, row, spaces);
  if (end.kind === 'several') return { reason: 'Several herdr spaces share its folder' };
  if (end.kind !== 'close') return { reason: 'herdr has no space for it, so it has its folder’s name' };
  // Its own is gone, and another has the folder.
  return began.length > 0 && !began.includes(end.space.id) ? { reason: ANOTHER_SPACE } : { space: end.space };
}
