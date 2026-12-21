import { type HostsSnapshot, type HostView, isLive } from './hosts';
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
  | { type: 'check_end_recovery'; terminal: TermId; created_ms: DecimalU64 };

export type ManagementWrite =
  | { type: 'create'; folder: string; name: string }
  | { type: 'close' | 'start_shell'; space: string; offer: DecimalU64 };
export type ManagementOp = ManagementRead | ManagementWrite;

export function isManagementWrite(op: ManagementOp): op is ManagementWrite {
  return op.type === 'create' || op.type === 'close' || op.type === 'start_shell';
}

export type ManagementResult =
  | { type: 'inventory'; spaces: ManagedSpace[] }
  | { type: 'directory'; path: string; parent: string | null; entries: { name: string; path: string }[]; truncated: boolean }
  | { type: 'created' | 'shell_started'; space: ManagedSpace; terminal: TermId }
  | { type: 'close_preview'; space: ManagedSpace; offer: DecimalU64; terminals: {
      id: TermId; name: string; attention: 'working' | 'blocked' | null;
    }[] }
  | { type: 'closed'; space: ManagedSpace; ended_count: number }
  | { type: 'space_inspection'; space: ManagedSpace; empty: boolean; offer: DecimalU64 | null }
  | { type: 'end_recovery'; terminal: TermId; created_ms: DecimalU64; current: boolean }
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
      if (op.type !== 'browse' || row['path'] !== op.path) break;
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
    case 'close_preview':
      if (op.type !== 'preview_close') break;
      return {
        type, space: targetSpace(), offer: parseDecimalU64(row['offer']),
        terminals: rows(row['terminals'], (item) => {
          const attention = item['attention'];
          if (attention !== null && attention !== 'working' && attention !== 'blocked') return invalid('attention');
          return { id: parseTermId(item['id']), name: text(item['name']), attention } as const;
        }, (item) => item.id),
      };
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
    case 'commit_unknown':
      if (op.type !== 'create' && op.type !== 'close') break;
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
