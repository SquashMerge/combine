import { type HostsSnapshot, type HostView, isLive } from './hosts';
import { type DecimalU64, type HostId, ModelError, asRecord, parseDecimalU64 } from './ids';
import type { ActionSession } from './terminalActions';

export interface PluginHostTarget {
  hostId: HostId;
  expected: ActionSession;
}

/** Plugin requests go to any live host: they need no herdr-core backend. */
export function pluginHostTarget(host: HostView | undefined): PluginHostTarget | null {
  if (host?.hostId == null || !isLive(host) || host.backend === null) return null;
  return {
    hostId: host.hostId,
    expected: { connectionNumber: host.connectionNumber, instance: host.backend.instance },
  };
}

/** Whether the connection the target was taken from is still the host's. */
export function pluginHostIsConnected(snapshot: HostsSnapshot | null, target: PluginHostTarget): boolean {
  const current = pluginHostTarget(snapshot?.hosts.find((host) => host.hostId === target.hostId));
  return current?.expected.connectionNumber === target.expected.connectionNumber;
}

/** The most bytes of a folder path a host accepts. */
export const PLUGIN_FOLDER_MAX_BYTES = 4096;

export function isPluginFolderTooLong(folder: string): boolean {
  return new TextEncoder().encode(folder).length > PLUGIN_FOLDER_MAX_BYTES;
}

export function isPluginFolder(folder: string): boolean {
  return folder.startsWith('/') && !folder.includes('\0') && !isPluginFolderTooLong(folder);
}

export type PluginHome = { type: 'host' } | { type: 'project'; path: string };

export interface PluginTarget {
  name: string;
  scope: PluginHome;
}

export type PluginPreview =
  | { type: 'starter' | 'sources' | 'uninstall'; target: PluginTarget }
  | { type: 'folder'; folder: string };

export type PluginOp =
  | { type: 'list' }
  | { type: 'preview'; of: PluginPreview }
  | { type: 'confirm'; offer: DecimalU64 }
  /** Approves each panel only while its manifest still has the hash the user was shown. */
  | { type: 'approve_panels'; panels: PanelManifest[] };

/** Whether the op can change the host: such a request runs to its receipt. */
export function isPluginWrite(op: PluginOp): boolean {
  return op.type === 'confirm' || op.type === 'approve_panels';
}

export interface PanelManifest {
  space: string;
  panel: string;
  manifest_hash: string;
  /** The approved manifest that `manifest_hash` was compared with. */
  approved_hash: string;
}

const PROJECT_STATES = ['not_project', 'present', 'missing', 'unknown'] as const;
const COPY_FIXES = ['repair', 'update', 'reinstall'] as const;
const FILE_CHANGES = ['same', 'added', 'changed', 'removed'] as const;
const SOURCE_KINDS = ['cli', 'mcp'] as const;
const SOURCE_STATES = ['approved', 'approve', 'approve_changed', 'add_tools', 'add', 'replace', 'missing'] as const;
const NOT_APPROVED_REASONS = ['changed', 'approval_changed', 'gone', 'not_ready'] as const;
const REFUSAL_CODES = [
  'changed', 'expired', 'busy', 'too_large', 'unavailable', 'update_combine', 'refused',
] as const;

export type ProjectState = (typeof PROJECT_STATES)[number];
export type CopyFix = (typeof COPY_FIXES)[number];
export type FileChange = (typeof FILE_CHANGES)[number];
export type SourceKind = (typeof SOURCE_KINDS)[number];
export type SourceState = (typeof SOURCE_STATES)[number];
export type NotApprovedReason = (typeof NOT_APPROVED_REASONS)[number];
export type PluginRefusalCode = (typeof REFUSAL_CODES)[number];

export type CopyState = { type: 'good' } | { type: 'differs' } | { type: 'unusable'; fix: CopyFix };

/** `title` is raw, as are the names and paths. */
export interface UpdatedPanel extends PanelManifest {
  title: string;
}

/**
 * The panels the user approved before that only an update of their plugin makes ask again, and
 * what the update lets them use that wasn't approved for them.
 */
export interface UpdatedPanels {
  panels: UpdatedPanel[];
  /** How many more there are than `panels` holds. */
  more: number;
  /** CLI labels, and tools as `server/tool`. */
  commands: string[];
  tools: string[];
  kinds: string[];
  /** Whether the plugin's own code draws one of `panels`. */
  pages: boolean;
}

export interface PanelNotApproved {
  space: string;
  panel: string;
  reason: NotApprovedReason;
}

/** A program a plugin runs that its host doesn't have: a raw name or full path. */
export interface MissingProgram {
  name: string;
  /** The command that signs in, where the host knows it. */
  sign_in: string | null;
  /** Where it is now, when only the path stored for it is out of date. */
  found: string | null;
}

export interface InstalledPlugin {
  target: PluginTarget;
  release: string;
  /** The installed copy, which `updated_panels` are of. */
  plugin_hash: string;
  project: ProjectState;
  copy: CopyState;
  update: string | null;
  /** The first of the `needs_approval_count` sources that wait only for an approval. */
  needs_approval: string[];
  needs_approval_count: number;
  /** How many sources the host has no definition of, but for those of a missing program. */
  not_set_up: number;
  missing_programs: MissingProgram[];
  /** The panels its last update left waiting for an approval. */
  updated_panels: UpdatedPanels | null;
}

export interface StarterRow {
  name: string;
  release: string;
}

export type InstallAction =
  | { type: 'install' | 'repair' | 'up_to_date' }
  | { type: 'update' | 'replace'; from: string };

export interface ReviewPanel {
  title: string;
  added: boolean;
}

export interface ReviewFile {
  path: string;
  hash: string;
  change: FileChange;
}

export type ReviewNote =
  /** The plugin has a panel type that its own page draws. */
  | { type: 'draws_panels' }
  | { type: 'new_major'; from: number; to: number }
  | { type: 'pins_may_break'; from: string }
  | { type: 'kinds_changed'; kinds: string[] };

export interface ToolReview {
  name: string;
  approved: boolean;
  /** The installed copy didn't declare it. */
  added: boolean;
}

/**
 * `command`, `url`, `cwd`, `details` and tool names are as the terminal prints them. `label`,
 * `env_names`, `bearer_env` and `used_by` are raw: escape them to show them.
 */
export interface SourceReview {
  kind: SourceKind;
  label: string;
  state: SourceState;
  command: string | null;
  url: string | null;
  cwd: string | null;
  details: string[];
  env_names: string[];
  bearer_env: string | null;
  tools: ToolReview[];
  dropped_tools: string[];
  used_by: string[];
  /** The installed copy didn't declare it, which is not the `add` state. */
  added: boolean;
}

/**
 * What the installed copy declares of a source and the new one doesn't: the source, or only
 * `tools` of it when `sources` still has its kind and label. `label` is raw.
 */
export interface RemovedSource {
  kind: SourceKind;
  label: string;
  tools: string[];
}

export type KeptSources =
  | { type: 'known'; labels: string[] }
  | { type: 'copy_unusable' | 'settings_unusable' };

/**
 * Panel titles, file and skipped paths, names, labels and kinds are raw strings from the host,
 * as are a target's name and project path.
 */
export type PluginReview =
  | {
    type: 'install'; target: PluginTarget; release: string; action: InstallAction; old_copy_unusable: boolean;
    panels: ReviewPanel[]; removed_panels: string[]; removed_sources: RemovedSource[]; sources: SourceReview[];
    unchecked: string[];
    files: ReviewFile[]; skipped: string[]; plugin_hash: string; notes: ReviewNote[];
  }
  | { type: 'sources'; target: PluginTarget; release: string; sources: SourceReview[] }
  | {
    type: 'uninstall'; target: PluginTarget; release: string; kept_sources: KeptSources;
    falls_back: string | null; dependents: string[]; refreshes: string[]; unchecked: string[];
  };

/** `guidance` and both messages are raw strings from the host. */
export type PluginOutcome =
  | {
    type: 'listed'; installed: InstalledPlugin[]; starters: StarterRow[];
    starters_missing: boolean; settings_unusable: boolean;
  }
  /** A review with no offer has nothing to confirm. */
  | {
    type: 'review'; offer: DecimalU64 | null; review: PluginReview;
    /** The panels confirming the review would leave waiting for an approval. */
    updated_panels: UpdatedPanels | null;
  }
  | { type: 'done'; release: string | null; guidance: string | null; needs_approval: boolean }
  | { type: 'partial'; message: string; plugin_changed: boolean; sources_changed: boolean }
  /** Every other panel of the request is approved. */
  | { type: 'panels_approved'; not_approved: PanelNotApproved[] }
  | { type: 'unknown' }
  | { type: 'refused'; code: PluginRefusalCode; message: string | null };

type Row = Record<string, unknown>;

function invalid(what: string): never {
  throw new ModelError(`Invalid plugin management ${what}`);
}

function record(value: unknown): Row {
  return asRecord(value, 'plugin management value');
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : invalid('text');
}

function optionalText(value: unknown): string | null {
  return value === null ? null : text(value);
}

function bool(value: unknown): boolean {
  return typeof value === 'boolean' ? value : invalid('flag');
}

function count(value: unknown): number {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= 0xffffffff
    ? value : invalid('count');
}

function member<T extends string>(value: unknown, members: readonly T[], what: string): T {
  return members.includes(value as T) ? value as T : invalid(what);
}

function list<T>(value: unknown, parse: (item: unknown) => T): T[] {
  return Array.isArray(value) ? value.map(parse) : invalid('list');
}

function unique<T>(items: T[], key: (item: T) => string): T[] {
  return new Set(items.map(key)).size === items.length ? items : invalid('duplicate list item');
}

function texts(value: unknown): string[] {
  return list(value, text);
}

export function parsePluginTarget(value: unknown): PluginTarget {
  const row = record(value);
  const scope = record(row['scope']);
  const name = text(row['name']);
  switch (scope['type']) {
    case 'host':
      return { name, scope: { type: 'host' } };
    case 'project':
      return { name, scope: { type: 'project', path: text(scope['path']) } };
    default:
      return invalid('scope');
  }
}

function sameTarget(a: PluginTarget, b: PluginTarget): boolean {
  return a.name === b.name && a.scope.type === b.scope.type
    && (a.scope.type !== 'project' || (b.scope.type === 'project' && a.scope.path === b.scope.path));
}

function copyState(value: unknown): CopyState {
  const row = record(value);
  switch (row['type']) {
    case 'good':
    case 'differs':
      return { type: row['type'] };
    case 'unusable':
      return { type: 'unusable', fix: member(row['fix'], COPY_FIXES, 'copy fix') };
    default:
      return invalid('copy state');
  }
}

function samePanel(a: { space: string; panel: string }, b: { space: string; panel: string }): boolean {
  return a.space === b.space && a.panel === b.panel;
}

const panelKey = (row: { space: string; panel: string }) => JSON.stringify([row.space, row.panel]);

function updatedPanels(value: unknown): UpdatedPanels | null {
  if (value === null) return null;
  const row = record(value);
  return {
    panels: unique(list(row['panels'], (item) => {
      const panel = record(item);
      return {
        space: text(panel['space']), panel: text(panel['panel']), title: text(panel['title']),
        manifest_hash: text(panel['manifest_hash']), approved_hash: text(panel['approved_hash']),
      };
    }), panelKey),
    more: count(row['more']),
    commands: texts(row['commands']),
    tools: texts(row['tools']),
    kinds: texts(row['kinds']), pages: bool(row['pages']),
  };
}

function installed(value: unknown): InstalledPlugin {
  const row = record(value);
  const needs_approval = texts(row['needs_approval']);
  const needs_approval_count = count(row['needs_approval_count']);
  if (needs_approval.length > needs_approval_count) return invalid('approval count');
  return {
    target: parsePluginTarget(row['target']),
    release: text(row['release']),
    plugin_hash: text(row['plugin_hash']),
    project: member(row['project'], PROJECT_STATES, 'project state'),
    copy: copyState(row['copy']),
    update: optionalText(row['update']),
    needs_approval,
    needs_approval_count,
    not_set_up: count(row['not_set_up']),
    missing_programs: unique(list(row['missing_programs'], (item) => {
      const program = record(item);
      return { name: text(program['name']), sign_in: optionalText(program['sign_in']), found: optionalText(program['found']) };
    }), (program) => program.name),
    updated_panels: updatedPanels(row['updated_panels']),
  };
}

function installAction(value: unknown): InstallAction {
  const row = record(value);
  switch (row['type']) {
    case 'install':
    case 'repair':
    case 'up_to_date':
      return { type: row['type'] };
    case 'update':
    case 'replace':
      return { type: row['type'], from: text(row['from']) };
    default:
      return invalid('install action');
  }
}

function reviewNote(value: unknown): ReviewNote {
  const row = record(value);
  switch (row['type']) {
    case 'new_major': {
      const { from, to } = row;
      return { type: 'new_major', from: count(from), to: count(to) };
    }
    case 'pins_may_break':
      return { type: 'pins_may_break', from: text(row['from']) };
    case 'draws_panels':
      return { type: 'draws_panels' };
    case 'kinds_changed':
      return { type: 'kinds_changed', kinds: texts(row['kinds']) };
    default:
      return invalid('review note');
  }
}

function sourceReview(value: unknown): SourceReview {
  const row = record(value);
  return {
    kind: member(row['kind'], SOURCE_KINDS, 'source kind'),
    label: text(row['label']),
    state: member(row['state'], SOURCE_STATES, 'source state'),
    command: optionalText(row['command']),
    url: optionalText(row['url']),
    cwd: optionalText(row['cwd']),
    details: texts(row['details']),
    env_names: texts(row['env_names']),
    bearer_env: optionalText(row['bearer_env']),
    tools: unique(list(row['tools'], (item) => {
      const tool = record(item);
      return { name: text(tool['name']), approved: bool(tool['approved']), added: bool(tool['added']) };
    }), (tool) => tool.name),
    dropped_tools: texts(row['dropped_tools']),
    used_by: texts(row['used_by']),
    added: bool(row['added']),
  };
}

function sourceReviews(value: unknown): SourceReview[] {
  return unique(list(value, sourceReview), (source) => JSON.stringify([source.kind, source.label]));
}

function removedSources(value: unknown): RemovedSource[] {
  return unique(list(value, (item) => {
    const row = record(item);
    return {
      kind: member(row['kind'], SOURCE_KINDS, 'source kind'),
      label: text(row['label']),
      tools: texts(row['tools']),
    };
  }), (source) => JSON.stringify([source.kind, source.label]));
}

function keptSources(value: unknown): KeptSources {
  const row = record(value);
  switch (row['type']) {
    case 'known':
      return { type: 'known', labels: texts(row['labels']) };
    case 'copy_unusable':
    case 'settings_unusable':
      return { type: row['type'] };
    default:
      return invalid('kept sources');
  }
}

function pluginReview(value: unknown, of: PluginPreview): PluginReview {
  const row = record(value);
  const type = row['type'];
  const target = parsePluginTarget(row['target']);
  const expected = of.type === 'folder' || of.type === 'starter' ? 'install' : of.type;
  if (type !== expected || (of.type !== 'folder' && !sameTarget(of.target, target))) {
    return invalid('review for this operation');
  }
  const release = text(row['release']);
  switch (expected) {
    case 'install':
      return {
        type: expected, target, release,
        action: installAction(row['action']),
        old_copy_unusable: bool(row['old_copy_unusable']),
        panels: list(row['panels'], (item) => {
          const panel = record(item);
          return { title: text(panel['title']), added: bool(panel['added']) };
        }),
        removed_panels: texts(row['removed_panels']),
        removed_sources: removedSources(row['removed_sources']),
        sources: sourceReviews(row['sources']),
        unchecked: texts(row['unchecked']),
        files: unique(list(row['files'], (item) => {
          const file = record(item);
          return {
            path: text(file['path']), hash: text(file['hash']),
            change: member(file['change'], FILE_CHANGES, 'file change'),
          };
        }), (file) => file.path),
        skipped: texts(row['skipped']),
        plugin_hash: text(row['plugin_hash']),
        notes: list(row['notes'], reviewNote),
      };
    case 'sources':
      return { type: expected, target, release, sources: sourceReviews(row['sources']) };
    case 'uninstall':
      return {
        type: expected, target, release,
        kept_sources: keptSources(row['kept_sources']),
        falls_back: optionalText(row['falls_back']),
        dependents: texts(row['dependents']),
        refreshes: texts(row['refreshes']),
        unchecked: texts(row['unchecked']),
      };
  }
}

export function parsePluginOutcome(value: unknown, op: PluginOp): PluginOutcome {
  const row = record(value);
  const type = row['type'];
  switch (type) {
    case 'refused': {
      const code = member(row['code'], REFUSAL_CODES, 'refusal code');
      const message = optionalText(row['message']);
      if (message !== null && code !== 'refused') break;
      return { type, code, message };
    }
    case 'listed':
      if (op.type !== 'list') break;
      return {
        type,
        installed: unique(list(row['installed'], installed), (item) => JSON.stringify(item.target)),
        starters: unique(list(row['starters'], (item) => {
          const starter = record(item);
          return { name: text(starter['name']), release: text(starter['release']) };
        }), (starter) => starter.name),
        starters_missing: bool(row['starters_missing']),
        settings_unusable: bool(row['settings_unusable']),
      };
    case 'review':
      if (op.type !== 'preview') break;
      return {
        type,
        offer: row['offer'] === null ? null : parseDecimalU64(row['offer']),
        review: pluginReview(row['review'], op.of),
        updated_panels: updatedPanels(row['updated_panels']),
      };
    case 'done':
      if (op.type !== 'confirm') break;
      return {
        type, release: optionalText(row['release']), guidance: optionalText(row['guidance']),
        needs_approval: bool(row['needs_approval']),
      };
    case 'partial':
      if (op.type !== 'confirm') break;
      return {
        type, message: text(row['message']),
        plugin_changed: bool(row['plugin_changed']), sources_changed: bool(row['sources_changed']),
      };
    case 'panels_approved': {
      if (op.type !== 'approve_panels') break;
      const not_approved = unique(list(row['not_approved'], (item) => {
        const left = record(item);
        return {
          space: text(left['space']), panel: text(left['panel']),
          reason: member(left['reason'], NOT_APPROVED_REASONS, 'reason'),
        };
      }), panelKey);
      if (!not_approved.every((left) => op.panels.some((asked) => samePanel(asked, left)))) break;
      return { type, not_approved };
    }
    case 'unknown':
      if (!isPluginWrite(op)) break;
      return { type };
  }
  return invalid('result for this operation');
}
