import { type DecimalU64, type HostId, ModelError, asRecord, parseDecimalU64 } from './ids';
import { noteRecordBytes } from './logRetention';
import { type JsonObject, type RecordsDescriptor, type RecordsResult, displayCell, parseDescriptor, parseResult } from './records';
import type { RendererName } from './render';
import { type MarkedText, plainText } from './markedText';
import { type DiffSubject, type PanelThread, parseDiffSubject, parsePanelThread } from './panelThreads';
import { type PluginTarget, parsePluginTarget } from './pluginManagement';
import { folderName } from './space';
import type { SkippedPanel } from './spawn';

export type PanelState =
  | 'validating'
  | 'fetching'
  | 'validated'
  | 'validated_parser_only'
  | 'failed'
  | 'untrusted'
  | 'removed';

export interface PanelError {
  code: string;
  message: string;
  line: number | null;
  column: number | null;
  snippet: string | null;
}

/** What a file panel's file is at the base commit. `text` is the whole text of the blob `blob`; `absent` is no such file. */
export type BaseVersion =
  | { type: 'same' }
  | { type: 'absent' }
  | { type: 'text'; blob: string; text: string }
  /** `message` is a sentence for the user. */
  | { type: 'problem'; code: string; message: string };

/** `path` is the file, as the panel's `file` names it. `base` is the name compared with, null when the automatic one couldn't be told; `commit` is null before the first commit and beside a problem git had. */
export interface FileBase {
  path: string;
  base: string | null;
  commit: string | null;
  version: BaseVersion;
}

/** One `file_base` reply: of a text the part at hand, and where the part after it starts. */
export interface FileBasePart {
  path: string;
  base: string | null;
  commit: string | null;
  result: Exclude<BaseVersion, { type: 'text' }> | { type: 'text'; blob: string; part: string; next: number | null };
}

/** The lines a permalink names, from `first` up to `last` of which `lines` may hold only the start, or why there are none. */
export type SnippetResult =
  | { type: 'lines'; first: number; last: number; from: 'project' | 'github'; lines: string[] }
  /** `message` is a sentence for the user. */
  /** `target` is the plugin whose sources the user has yet to approve. */
  | { type: 'problem'; code: string; message: string; target?: PluginTarget };

/** A worktree of the repository a space is in. */
export interface Worktree {
  /** What a choice of it sends back. */
  path: string;
  /** Null when none is checked out. */
  branch: string | null;
  /** Null before the first commit. */
  commit: string | null;
  /** When it last changed as far as the host knows; null when it knows nothing. */
  changedMs: number | null;
  locked: boolean;
  /** The one the space's folder is in. */
  own: boolean;
}

/** The space's own first, then the newest first; `leftOut` weren't sent for their number. */
export interface WorktreeList {
  worktrees: Worktree[];
  leftOut: number;
}

/** `message` is a sentence for the user. */
interface WorktreeProblem { type: 'problem'; code: string; message: string }
type WorktreesResult = ({ type: 'list' } & WorktreeList) | WorktreeProblem;
/** `stopped`: another count, or none, was asked for since. */
export type WorktreeCount =
  /** `files` is null when only the time was asked for. */
  | { type: 'count'; files: number | null; changedMs: number | null }
  | { type: 'stopped' }
  | WorktreeProblem;

/** A project's Markdown files, by path in the project; `truncated` when a bound left files out, or may have. */
export interface ProjectFiles {
  files: string[];
  truncated: boolean;
}

export type CreatedBy = { type: 'user' } | { type: 'agent'; slot: string | null };

/** Where a panel lives: in the project's `.workspace/`, or in the daemon's own data. */
export type PanelLifetime = 'persistent' | 'scratch';

export type RefreshPolicy = 'interval' | 'manual';

export interface PanelRefresh {
  policy: RefreshPolicy;
  intervalSecs: number | null;
}

export type ResultMark = 'current' | 'failed' | 'stale';

/** What a plugin panel's entry says about its current result; it carries no records. */
export interface ResultAnnouncement {
  resultId: DecimalU64;
  generation: DecimalU64;
  targetGeneration?: DecimalU64;
  descriptorHash: string;
  recordType: string;
  bytes: number;
  records: number;
  errors: number;
  recordsCapped: boolean;
  asOfMs: number;
  finishedMs: number;
  mark: ResultMark;
  /** Missing on older callers; the parser supplies false. */
  freshPublication?: boolean;
  /**
   * The kept later pages of the result, oldest first, at most {@link LATER_PAGES_MAX}. Absent when
   * the daemon holds none: the parser never produces an empty list.
   */
  laterPages?: readonly DecimalU64[];
  /** What the result is of, when it was loaded for a selection. */
  subject?: DiffSubject;
  /** What the result is a diff of; only the built-in Local changes panel's has it (protocol 24). */
  changes?: ResultChanges;
}

/** What git is in the middle of in the space's folder. */
export type GitOperation = 'merge' | 'rebase' | 'cherry_pick' | 'revert';

/** What a Local changes result compares, and what it leaves out. */
export interface ResultChanges {
  /** The name compared with: `origin/main`, `HEAD`, or what was chosen. */
  base: string;
  /** The base commit's ID; null before the first commit. */
  commit: string | null;
  /** The current branch; null when none is checked out. */
  branch: string | null;
  doing: GitOperation | null;
  conflicts: number;
  newFilesLeftOut: number;
  /** The space's folder inside the repository, ending in `/`; absent at its top. */
  prefix?: string;
  /** The worktree it was read in; absent for the space's own folder. */
  worktree?: string;
}

/** The most later pages the daemon announces for a result. */
export const LATER_PAGES_MAX = 64;

/** `reference` is `<plugin>@<major>/<panel type>`. */
export interface PluginPanel {
  reference: string;
  kind: PanelKind | null;
  refresh: PanelRefresh | null;
  manifestHash: string | null;
  announcement: ResultAnnouncement | null;
  /** Missing on older callers; the parser supplies false. */
  selectionEmpty?: boolean;
  /**
   * The target generation of the failed run shown while the panel has no result (#425,
   * protocol 23). A Retry names it, so it reruns only that failure.
   */
  failedGeneration?: DecimalU64;
  /** The plugin with a source not approved on the host, while the panel has failed. */
  sourceApproval?: PluginTarget;
  /** The worktree a Local changes panel was made to show; absent for the space's folder. */
  worktree?: string;
  /** The topics an Events panel shows, with a space between them (protocol 25). */
  topics?: string;
}

/** The currently resolved fill, which need not have produced the last good result. */
export interface PanelKind {
  id: string;
  hash: string;
}

export interface PanelSummary {
  id: string;
  title: string | null;
  renderer: RendererName;
  revision: DecimalU64;
  state: PanelState;
  error: PanelError | null;
  createdBy: CreatedBy | null;
  lifetime: PanelLifetime;
  /** Null for a static panel. The parsers always fill it; a missing field reads as null. */
  plugin?: PluginPanel | null;
  /** The project file the panel shows; absent when it shows none. */
  file?: FollowedFile;
  /** The page of a web panel, or of a plugin's panel that draws its own; absent on any other. */
  page?: PageSummary;
}

const PAGE_ASKS = ['found', 'elsewhere', 'changed', 'sites', 'revoked', 'no_identity', 'panel'] as const;
export type PageAskReason = (typeof PAGE_ASKS)[number];

/** What a host says of a web panel's page. */
export interface PageSummary {
  /** Null until its files were first read whole. */
  version: string | null;
  /** The sites it may reach, or `*` alone for any; empty for none. */
  hosts: string[];
  files: DecimalU64;
  bytes: DecimalU64;
  /** Later versions load without asking. */
  madeHere: boolean;
  /** Why the version waits for the user; null while it may load. */
  ask: PageAskReason | null;
  /** The sites it wasn't allowed yet, while `ask` is `sites`. */
  newHosts: string[];
  /** Files that differ from the version last allowed, and how many more. */
  changed: string[];
  changedMore: DecimalU64;
  /** Why the files, as they are now, aren't `version`. */
  problem: string | null;
  /** Set for a plugin's page. `withoutPages` is its panel type to offer where no page can be shown. */
  plugin?: { withoutPages: string | null };
}

/**
 * `path` is relative to the project's folder. `problem` says why the file can't be shown now, while
 * the panel still shows its last text.
 */
export interface FollowedFile {
  path: string;
  problem?: string;
}

/** A persistent panel closed this run, its files kept; ⌘K can reopen it. */
export interface ClosedPanel {
  id: string;
  title: string | null;
  renderer: RendererName;
}

export interface PanelList {
  space: string;
  panels: PanelSummary[];
  closedPanels: ClosedPanel[];
  skipped: SkippedPanel[];
  error: string | null;
}

export interface PanelContent {
  space: string;
  id: string;
  revision: DecimalU64;
  renderer: RendererName;
  source: string;
  state: PanelState;
  error: PanelError | null;
  /** A records panel's descriptor, else null. The parsers always fill it; a missing field reads as null. */
  descriptor?: RecordsDescriptor | null;
  /** A records panel's result, else null. The parsers always fill it; a missing field reads as null. */
  result?: RecordsResult | null;
  /** The byte offset of the next part of a file panel's text; absent on the last part. */
  next?: number;
}

/** A plugin panel's current result, as a pull answers it. */
export interface PanelResultContent {
  space: string;
  panel: string;
  resultId: DecimalU64;
  descriptorHash: string;
  /** The kind that produced this exact result, not the current fill from the panel list. */
  kindHash: string | null;
  descriptor: RecordsDescriptor;
  result: RecordsResult;
  /** How many records a stream has appended to this result, which is the next append's `fromSeq`. */
  appended: DecimalU64;
  /** The stream's running count of lines it dropped. */
  linesDropped: DecimalU64;
  /** Where the stream behind a chart or a table stood; left out for any other result. */
  stream?: ResultStream;
}

export interface ResultStream {
  /** False once the stream has stopped: no update follows under this result ID. */
  live: boolean;
  /** How many points the chart left out, in all: older than its newest, or in another unit. */
  pointsSkipped: DecimalU64;
  /** When the newest line of the last accepted update was read; null before the first. */
  updatedMs: number | null;
}

export type ParamSource = 'panel' | 'setting' | 'default';

export interface ManifestParam {
  name: string;
  value: unknown;
  from: ParamSource;
  setting: string | null;
}

/** What approving a plugin panel would approve. `manifest` is the canonical text `manifestHash` covers. */
export interface ExecutionManifest {
  space: string;
  panel: string;
  manifestHash: string;
  approved: boolean;
  manifest: string;
  params: ManifestParam[];
  unapprovedSettings: string[];
  also: string[];
  /** Approving it counts in every space on the host, for the detail popup only. */
  everySpace: boolean;
}

export type RenderStatus = 'rendered' | 'render_failed';

export interface RenderReport {
  space: string;
  panel: string;
  revision: DecimalU64;
  status: RenderStatus;
  error: PanelError | null;
}

/** A parameter value or setting value: a string, a finite number or a boolean. */
export type ScalarValue = string | number | boolean;

export type ParamType = 'string' | 'integer' | 'number' | 'boolean';

export type StringFormat = 'date_time' | 'uri';

/** One parameter of a panel type. `type` of the wire is `kind` here; `enum` is `enumValues` and `const` is `constValue`. */
export interface ParamListing {
  name: string;
  kind: ParamType;
  title: string | null;
  description: string | null;
  required: boolean;
  default: ScalarValue | null;
  enumValues: ScalarValue[] | null;
  constValue: ScalarValue | null;
  minimum: number | null;
  maximum: number | null;
  minLength: number | null;
  maxLength: number | null;
  pattern: string | null;
  format: StringFormat | null;
  /** The space setting key that gives this parameter a value, if it names one. */
  setting: string | null;
}

/** `reference` is `<plugin>@<major>/<panel type>`. */
export interface PanelTypeListing {
  reference: string;
  panelType: string;
  title: string;
  produces: string;
  /** The kind the type fills; absent for one that draws its records itself. */
  fills?: string;
  params: ParamListing[];
}

export type PluginScope = 'host' | 'project';

export type PluginAvailability =
  | 'available'
  | 'plugin_unavailable'
  | 'lockfile_mismatch'
  | 'lockfile_unusable';

/** `message` is null exactly when the plugin is available. */
export interface PluginEntry {
  name: string;
  major: number;
  release: string;
  scope: PluginScope;
  description: string | null;
  availability: PluginAvailability;
  message: string | null;
  types: PanelTypeListing[];
}

export interface SkippedPlugin {
  /** `<name>@<major>`. */
  plugin: string;
  reason: string;
}

export type SettingsState = 'loading' | 'missing' | 'loaded' | 'unusable';

/** `values` is empty unless the state is `loaded`; `reason` is set exactly when it is `unusable`. */
export interface SettingsListing {
  state: SettingsState;
  values: ReadonlyMap<string, ScalarValue>;
  reason: string | null;
}

/** The plugins a space can place and its setting values, as the host last listed them. */
export interface SpacePlugins {
  space: string;
  plugins: PluginEntry[];
  skipped: SkippedPlugin[];
  settings: SettingsListing;
}

export type PanelsChanged =
  | { kind: 'list'; hostId: string; nativeSession: DecimalU64; request: DecimalU64 | null; list: PanelList }
  | { kind: 'panel'; hostId: string; request: DecimalU64; panel: PanelContent }
  | { kind: 'result'; hostId: string; nativeSession: DecimalU64; request: DecimalU64; result: PanelResultContent }
  | { kind: 'kind'; hostId: string; nativeSession: DecimalU64; request: DecimalU64; hash: unknown; definitionJson: unknown }
  | { kind: 'manifest'; hostId: string; request: DecimalU64; manifest: ExecutionManifest }
  | { kind: 'approved'; hostId: string; request: DecimalU64; space: string; panel: string; manifestHash: string }
  | { kind: 'closed' | 'pinned' | 'reopened'; hostId: string; request: DecimalU64; space: string; panel: string }
  | { kind: 'space_plugins'; hostId: string; request: DecimalU64 | null; plugins: SpacePlugins }
  | { kind: 'changes_reviews'; hostId: string; nativeSession: DecimalU64; reviews: ChangesReviews }
  | { kind: 'created'; hostId: string; request: DecimalU64; space: string; panel: string }
  | ({ kind: 'files'; hostId: string; request: DecimalU64; space: string } & ProjectFiles)
  | ({ kind: 'file_base'; hostId: string; request: DecimalU64 } & FileBasePart)
  | { kind: 'snippet'; hostId: string; request: DecimalU64; result: SnippetResult }
  | { kind: 'worktrees'; hostId: string; request: DecimalU64; result: WorktreesResult }
  | { kind: 'worktree_count'; hostId: string; request: DecimalU64; result: WorktreeCount }
  | { kind: 'worktree_chosen'; hostId: string; request: DecimalU64; result: { type: 'chosen' } | WorktreeProblem }
  | { kind: 'setting_saved'; hostId: string; request: DecimalU64; space: string; key: string; approved: boolean }
  | { kind: 'error'; hostId: string; request: DecimalU64; code: string; message: string }
  | {
      kind: 'append';
      hostId: string;
      nativeSession: DecimalU64;
      space: string;
      panel: string;
      resultId: DecimalU64;
      fromSeq: DecimalU64;
      records: JsonObject[];
      linesDropped: DecimalU64;
      /** For a chart: how many points are left once these are added and the oldest dropped. */
      kept?: DecimalU64;
      updatedMs?: number;
    }
  /** The records a stream put in place of all records of a table or a category chart. */
  | {
      kind: 'replace';
      hostId: string;
      nativeSession: DecimalU64;
      space: string;
      panel: string;
      resultId: DecimalU64;
      seq: DecimalU64;
      records: JsonObject[];
      updatedMs: number;
    }
  /** Where the stream behind a chart or a table stands. */
  | {
      kind: 'stream_state';
      hostId: string;
      nativeSession: DecimalU64;
      space: string;
      panel: string;
      resultId: DecimalU64;
      live: boolean;
      linesDropped: DecimalU64;
      pointsSkipped: DecimalU64;
    }
  | { kind: 'disconnected'; hostId: string; nativeSession: DecimalU64 }
  | PageRequested
  | SelectionReply
  | { kind: 'thread'; hostId: string; nativeSession: DecimalU64; space: string; panel: string; thread: PanelThread | null }
  | { kind: 'thread_done'; hostId: string; request: DecimalU64; space: string; panel: string; id: DecimalU64 | null; differs: boolean }
  | { kind: 'selection_cleared'; hostId: string; nativeSession: DecimalU64; space: string; key: string; reason: 'no_setter' | 'schema_changed' | 'schema_disagreement' };

/** How the daemon answered a `request_page`. */
export type PageOutcome =
  | { outcome: 'published'; resultId: DecimalU64 }
  | { outcome: 'failed'; code: string; message: string }
  | { outcome: 'superseded' }
  | {
      outcome: 'refused';
      code: 'not_paged' | 'not_offered' | 'busy' | 'full' | 'not_runnable';
      message: string;
    };

export type PageRequested = {
  kind: 'page_requested';
  hostId: string;
  nativeSession: DecimalU64;
  request: DecimalU64;
  space: string;
  panel: string;
} & PageOutcome;

interface PanelDrawRequest {
  hostId: HostId;
  nativeSession: DecimalU64;
  space: string;
  panel: string;
  resultId: DecimalU64;
  targetGeneration?: DecimalU64;
}

export interface PanelRefreshRequest extends Omit<PanelDrawRequest, 'resultId'> {
  /**
   * The drawn result to refresh. A Retry of a panel the watch was offered no result for (#425,
   * protocol 23) names none, and is then a gesture whose `targetGeneration` is the panel's
   * `failedGeneration`.
   */
  resultId?: DecimalU64;
  /**
   * A placed panel's Retry names the revision it was shown failing, which the host requires to be
   * current; a private handle's names none. A refresh of a drawn result names none.
   */
  revision?: DecimalU64;
  provenance: 'automatic' | 'gesture';
}

export interface PanelEmitRequest extends PanelDrawRequest {
  topic: string;
  payloadJson: string;
}

/** Admission, not completion of a loader run. */
export type PanelRefreshOutcome = { outcome: 'admitted' | 'ignored' };

export interface DetailScope {
  hostId: HostId;
  nativeSession: DecimalU64;
  space: string;
}

export interface DetailRowOrigin {
  firstResultId: DecimalU64;
  rowResultId: DecimalU64;
  rowIndex: number;
}

export interface DetailSource extends DetailRowOrigin {
  sourcePanel: string;
  targetGeneration?: DecimalU64;
  /** The layout tab the window shows: only a detail panel in it counts as visible. */
  layoutTab?: string;
  /** The panels it shows there: a detail panel behind another tab of its tile doesn't count. */
  shownPanels?: readonly string[];
}

export interface RelatedDetailSource {
  sourcePanel: string;
  firstResultId: DecimalU64;
  targetGeneration?: DecimalU64;
  related: { list: 'detail' | 'record'; index: number; sourceActivation?: DecimalU64 };
  layoutTab?: string;
  shownPanels?: readonly string[];
}

/** What fills Reviews beside the panels that show one folder. Without a view or an error there is none. */
export interface FolderReviews {
  /** The branch the view and its result are of; null without one (protocol 27). */
  branch: string | null;
  view: DetailView | null;
  /** `git.reviews` names nothing that could be run, or this worktree can't have a view now. */
  error: PanelError | null;
}

/** What fills Reviews beside the Local changes panels of a space: of its own folder, and of other worktrees. */
export interface ChangesReviews extends FolderReviews {
  space: string;
  /** Those that panels show, by path as `PluginPanel.worktree` has it (protocol 27). */
  worktrees: readonly ({ worktree: string } & FolderReviews)[];
}

export interface DetailView {
  panel: string;
  title: string;
  state: PanelState;
  error: PanelError | null;
  plugin: PluginPanel;
}

export type DetailCall =
  | { type: 'get_panel_result'; panel: string; resultId: DecimalU64 }
  | { type: 'get_kind'; hash: string }
  | { type: 'get_execution_manifest'; panel: string }
  | { type: 'approve_panel'; panel: string; manifestHash: string }
  | ({ type: 'request_panel_refresh' } & Pick<PanelRefreshRequest, 'panel' | 'resultId' | 'targetGeneration' | 'provenance'>)
  | { type: 'request_page'; panel: string; cursor: string };

export type DetailReply =
  | { operation: 'get_panel_result'; result: PanelResultContent }
  | { operation: 'get_kind'; hash: string; definition: JsonObject }
  | { operation: 'get_execution_manifest'; manifest: ExecutionManifest }
  | { operation: 'approve_panel'; panel: string; manifestHash: string }
  | { operation: 'request_panel_refresh'; panel: string; refresh: PanelRefreshOutcome }
  | { operation: 'request_page'; panel: string; page: PageOutcome };

const DETAIL_OUTCOMES = ['opened', 'pinned', 'unavailable', 'stale_source', 'not_ready', 'busy', 'superseded'] as const;
export type DetailOutcome = typeof DETAIL_OUTCOMES[number];
const DETAIL_OPERATIONS = ['get_panel_result', 'get_kind', 'get_execution_manifest', 'approve_panel', 'request_panel_refresh', 'request_page'] as const;

export type DetailEvent =
  | { type: 'admission'; mutation: string; request: DecimalU64; detailOutcome: DetailOutcome | null }
  | { type: 'state'; views: readonly DetailView[] }
  | ({ type: 'reply'; callId: number; request: DecimalU64 } & DetailReply)
  | { type: 'error'; callId: number; operation: DetailCall['type']; code: string; message: string };

function memberOf<T extends string>(value: unknown, values: readonly T[], what: string): T {
  const member = values.find((item) => item === value);
  if (member === undefined) throw new ModelError(`invalid ${what}`);
  return member;
}

function detailFields(value: Record<string, unknown>, ...keys: string[]): void {
  if (Object.keys(value).length !== keys.length || keys.some((key) => !Object.hasOwn(value, key))) {
    throw new ModelError('invalid detail event fields');
  }
}

export function parseDetailEvent(value: unknown): Omit<DetailScope, 'hostId'> & {
  hostId: string; token: string; activation: DecimalU64; event: DetailEvent;
} {
  const r = asRecord(value, 'detail event');
  detailFields(r, 'kind', 'hostId', 'nativeSession', 'space', 'token', 'activation', 'event');
  const token = str(r.token, 'detail token');
  if (r.kind !== 'detail_modal' || !/^[0-9a-f]{32}$/.test(token)) throw new ModelError('invalid detail envelope');
  const e = asRecord(r.event, 'detail event body');
  const event = parseDetailBody(e);
  return {
    hostId: str(r.hostId, 'detail host'), nativeSession: parseDecimalU64(r.nativeSession),
    space: str(r.space, 'detail space'), token, activation: parseDecimalU64(r.activation), event,
  };
}

function parseDetailView(value: unknown): DetailView {
  const view = asRecord(value, 'detail view');
  detailFields(view, 'panel', 'title', 'state', 'error', 'plugin');
  const plugin = parsePlugin(view.plugin, 'detail plugin');
  if (plugin === null) throw new ModelError('invalid detail view');
  return {
    panel: str(view.panel, 'detail panel'), plugin, title: str(view.title, 'detail title'),
    state: panelState(view.state, 'detail state'), error: parseError(view.error, 'detail error'),
  };
}

function parseDetailBody(e: Record<string, unknown>): DetailEvent {
  if (e.type === 'admission') {
    detailFields(e, 'type', 'mutation', 'request', 'detailOutcome');
    return {
      type: 'admission', mutation: str(e.mutation, 'detail mutation'), request: parseDecimalU64(e.request),
      detailOutcome: e.detailOutcome === null ? null : memberOf(e.detailOutcome, DETAIL_OUTCOMES, 'detail outcome'),
    };
  }
  if (e.type === 'state') {
    detailFields(e, 'type', 'views');
    const handles = new Set<string>();
    const views = array(e.views, 'detail views');
    if (views.length > 3) throw new ModelError('too many detail views');
    return { type: 'state', views: views.map((value) => {
      const view = parseDetailView(value);
      if (handles.has(view.panel)) throw new ModelError('invalid detail view');
      handles.add(view.panel);
      return view;
    }) };
  }
  if (e.type !== 'error' && e.type !== 'reply') throw new ModelError('invalid detail event type');
  const callId = count(e.callId, 'detail callId');
  if (callId === 0 || callId > 0xffff_ffff) throw new ModelError('invalid detail callId');
  const operation = memberOf(e.operation, DETAIL_OPERATIONS, 'detail operation');
  if (e.type === 'error') {
    detailFields(e, 'type', 'callId', 'operation', 'code', 'message');
    return { type: 'error', callId, operation, code: str(e.code, 'detail error code'), message: str(e.message, 'detail error message') };
  }
  detailFields(e, 'type', 'callId', 'operation', 'payload');
  const payload = asRecord(e.payload, 'detail reply');
  const base = { type: 'reply' as const, callId, request: parseDecimalU64(payload.request) };
  switch (operation) {
    case 'get_panel_result':
      detailFields(payload, 'request', 'result');
      return { ...base, operation, result: parseResultContent(payload.result) };
    case 'get_kind':
      detailFields(payload, 'request', 'hash', 'definitionJson');
      return { ...base, operation, hash: kindHash(payload.hash, 'detail kind hash'),
        definition: asRecord(JSON.parse(str(payload.definitionJson, 'detail kind definition')), 'detail kind definition') };
    case 'get_execution_manifest':
      detailFields(payload, 'request', 'manifest');
      return { ...base, operation, manifest: parseExecutionManifest(payload.manifest) };
    case 'approve_panel':
      detailFields(payload, 'request', 'panel', 'manifestHash');
      return { ...base, operation, panel: str(payload.panel, 'detail panel'), manifestHash: str(payload.manifestHash, 'detail manifest hash') };
    case 'request_panel_refresh':
      detailFields(payload, 'request', 'panel', 'outcome');
      return { ...base, operation, panel: str(payload.panel, 'detail panel'),
        refresh: { outcome: memberOf(payload.outcome, ['admitted', 'ignored'] as const, 'detail refresh outcome') } };
    case 'request_page': {
      const page = parsePageOutcome(payload);
      const extras = page.outcome === 'published' ? ['resultId'] : 'code' in page ? ['code', 'message'] : [];
      detailFields(payload, 'request', 'panel', 'outcome', ...extras);
      return { ...base, operation, panel: str(payload.panel, 'detail panel'), page };
    }
  }
}

/** An append receipt, not just acknowledgement that IPC enqueued a request. */
export interface PanelEmitOutcome {
  cursor: { epoch: DecimalU64; seq: DecimalU64 };
}

interface PanelDrawReply {
  hostId: string;
  nativeSession: DecimalU64;
  request: DecimalU64;
  space: string;
  panel: string;
  token: string;
}

export type PanelRefreshReply = PanelDrawReply & (
  | ({ kind: 'panel_refresh_requested' } & PanelRefreshOutcome)
  | { kind: 'panel_refresh_error'; code: string; message: string }
);

export type PanelEmitReply = PanelDrawReply & (
  | ({ kind: 'panel_event_emitted' } & PanelEmitOutcome)
  | { kind: 'panel_event_emit_error'; code: string; message: string }
);

function panelDrawReply(r: Record<string, unknown>, what: string): PanelDrawReply {
  const token = r['token'];
  if (typeof token !== 'string' || !/^[0-9a-f]{32}$/.test(token)) {
    throw new ModelError(`invalid ${what} token`);
  }
  return {
    hostId: str(r['hostId'], `${what}.hostId`),
    nativeSession: parseDecimalU64(r['nativeSession']),
    request: parseDecimalU64(r['request']),
    space: str(r['space'], `${what}.space`),
    panel: str(r['panel'], `${what}.panel`),
    token,
  };
}

/** Draw replies use an IPC token, not the request-ID inbox used by other panel commands. */
export function parsePanelRefreshReply(r: Record<string, unknown>): PanelRefreshReply | null {
  const kind = r['kind'];
  if (kind !== 'panel_refresh_requested' && kind !== 'panel_refresh_error') return null;
  const base = panelDrawReply(r, 'panel refresh reply');
  if (kind === 'panel_refresh_error') {
    return { ...base, kind, code: str(r['code'], 'panel refresh reply.code'), message: str(r['message'], 'panel refresh reply.message') };
  }
  const outcome = r['outcome'];
  if (outcome !== 'admitted' && outcome !== 'ignored') throw new ModelError('invalid panel refresh reply outcome');
  return { ...base, kind, outcome };
}

export function parsePanelEmitReply(r: Record<string, unknown>): PanelEmitReply | null {
  const kind = r['kind'];
  if (kind !== 'panel_event_emitted' && kind !== 'panel_event_emit_error') return null;
  const base = panelDrawReply(r, 'panel event reply');
  if (kind === 'panel_event_emit_error') {
    return { ...base, kind, code: str(r['code'], 'panel event reply.code'), message: str(r['message'], 'panel event reply.message') };
  }
  const cursor = asRecord(r['cursor'], 'panel event reply.cursor');
  return { ...base, kind, cursor: { epoch: parseDecimalU64(cursor['epoch']), seq: parseDecimalU64(cursor['seq']) } };
}

export type SelectionReply = {
  kind: 'selection_reply';
  hostId: string;
  nativeSession: DecimalU64;
  space: string;
  mutation: string;
  key: string;
} & (
  | { outcome: 'applied' | 'ignored'; valueJson: string | null }
  | { outcome: 'refused' | 'unavailable'; code: string; message: string }
);

interface SelectionAddress {
  hostId: HostId;
  nativeSession: DecimalU64;
  space: string;
  mutation: string;
}

export interface SelectionMutation extends SelectionAddress {
  key: string;
  valueJson: string | null;
  reason: 'gesture' | 'cleared' | 'restore';
  expectedJson?: string;
  /** Where a gesture's value was chosen. A detail gesture's own source says it instead. */
  chosenIn?: ChosenIn;
}

/** A record of one result of a panel, a first or a later page. */
export interface ChosenIn {
  panel: string;
  resultId: DecimalU64;
  row: number;
}

export interface RelatedSelectionMutation extends SelectionAddress {
  reason: 'gesture';
  key?: never;
  valueJson?: never;
  expectedJson?: never;
  chosenIn?: never;
}

export function isRelatedSelectionKey(key: string): boolean {
  return key === 'selected_issue' || key === 'selected_pr';
}

export type PanelsEvent = Extract<PanelsChanged, { kind: 'list' | 'space_plugins' | 'disconnected' | 'append' | 'replace' | 'stream_state' | 'selection_reply' | 'selection_cleared' | 'thread' | 'changes_reviews' }>;

/** What the host sends for a space whose panels it has not read yet. */
export const PANELS_LOADING = "the space's panels are loading";

const PANEL_STATES: readonly PanelState[] = [
  'validating',
  'fetching',
  'validated',
  'validated_parser_only',
  'failed',
  'untrusted',
  'removed',
];

function str(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

function nullableStr(value: unknown, what: string): string | null {
  return value === null ? null : str(value, what);
}

function isKindHash(value: unknown): value is string {
  return typeof value === 'string' && value.length === 64 && /^[0-9a-f]+$/.test(value);
}

function kindHash(value: unknown, what: string): string {
  if (!isKindHash(value)) throw new ModelError(`${what} must be a kind hash`);
  return value;
}

function parsePanelKind(value: unknown, what: string): PanelKind | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  const id = str(r['id'], `${what}.id`);
  if (!/^[a-z][a-z0-9-]{0,31}\/[a-z][a-z0-9-]{0,31}$/.test(id)) {
    throw new ModelError(`${what}.id must be a kind ID`);
  }
  return { id, hash: kindHash(r['hash'], `${what}.hash`) };
}

function nullableCount(value: unknown, what: string): number | null {
  if (value === null) return null;
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw new ModelError(`${what} must be a non-negative integer or null`);
  }
  return value;
}

function array(value: unknown, what: string): unknown[] {
  if (!Array.isArray(value)) throw new ModelError(`${what} must be an array`);
  return value;
}

function renderer(value: unknown, what: string): RendererName {
  if (value !== 'mermaid' && value !== 'markdown' && value !== 'records' && value !== 'web') {
    throw new ModelError(`${what} must be "mermaid", "markdown", "records" or "web"`);
  }
  return value;
}

function panelState(value: unknown, what: string): PanelState {
  const found = PANEL_STATES.find((state) => state === value);
  if (found === undefined) throw new ModelError(`${what} is not a panel state`);
  return found;
}

function parseError(value: unknown, what: string): PanelError | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  return {
    code: str(r['code'], `${what}.code`),
    message: str(r['message'], `${what}.message`),
    line: nullableCount(r['line'], `${what}.line`),
    column: nullableCount(r['column'], `${what}.column`),
    snippet: nullableStr(r['snippet'], `${what}.snippet`),
  };
}

function parseCreatedBy(value: unknown, what: string): CreatedBy | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  switch (r['type']) {
    case 'user':
      return { type: 'user' };
    case 'agent':
      return { type: 'agent', slot: nullableStr(r['slot'], `${what}.slot`) };
    default:
      throw new ModelError(`${what}.type must be "user" or "agent"`);
  }
}

function parseLifetime(value: unknown, what: string): PanelLifetime {
  if (value !== 'persistent' && value !== 'scratch') {
    throw new ModelError(`${what} must be "persistent" or "scratch"`);
  }
  return value;
}

function count(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw new ModelError(`${what} must be a non-negative integer`);
  }
  return value;
}

function bool(value: unknown, what: string): boolean {
  if (typeof value !== 'boolean') throw new ModelError(`${what} must be a boolean`);
  return value;
}

function omittedFalse(value: unknown, what: string): boolean {
  return value === undefined ? false : bool(value, what);
}

function parseRefresh(value: unknown, what: string): PanelRefresh | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  const policy = r['policy'];
  if (policy !== 'interval' && policy !== 'manual') {
    throw new ModelError(`${what}.policy must be "interval" or "manual"`);
  }
  return { policy, intervalSecs: nullableCount(r['intervalSecs'], `${what}.intervalSecs`) };
}

function parseAnnouncement(value: unknown, what: string): ResultAnnouncement | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  const mark = r['mark'];
  if (mark !== 'current' && mark !== 'failed' && mark !== 'stale') {
    throw new ModelError(`${what}.mark must be "current", "failed" or "stale"`);
  }
  const targetGeneration = r['targetGeneration'];
  const laterPages = r['laterPages'];
  const subject = r['subject'];
  const changes = r['changes'];
  return {
    resultId: parseDecimalU64(r['resultId']),
    generation: parseDecimalU64(r['generation']),
    ...(targetGeneration === undefined ? {} : { targetGeneration: parseDecimalU64(targetGeneration) }),
    descriptorHash: str(r['descriptorHash'], `${what}.descriptorHash`),
    recordType: str(r['recordType'], `${what}.recordType`),
    bytes: count(r['bytes'], `${what}.bytes`),
    records: count(r['records'], `${what}.records`),
    errors: count(r['errors'], `${what}.errors`),
    recordsCapped: bool(r['recordsCapped'], `${what}.recordsCapped`),
    asOfMs: count(r['asOfMs'], `${what}.asOfMs`),
    finishedMs: count(r['finishedMs'], `${what}.finishedMs`),
    mark,
    freshPublication: omittedFalse(r['freshPublication'], `${what}.freshPublication`),
    ...(laterPages === undefined ? {} : { laterPages: parseLaterPages(laterPages, `${what}.laterPages`) }),
    ...(subject === undefined ? {} : { subject: parseDiffSubject(subject, `${what}.subject`) }),
    ...(changes === undefined ? {} : { changes: parseChanges(changes, `${what}.changes`) }),
  };
}

const GIT_OPERATIONS: readonly string[] = ['merge', 'rebase', 'cherry_pick', 'revert'] satisfies GitOperation[];

function parseChanges(value: unknown, what: string): ResultChanges {
  const r = asRecord(value, what);
  const doing = r['doing'];
  if (doing !== null && !(typeof doing === 'string' && GIT_OPERATIONS.includes(doing))) {
    throw new ModelError(`${what}.doing is not a known operation`);
  }
  return {
    base: str(r['base'], `${what}.base`),
    commit: r['commit'] === null ? null : str(r['commit'], `${what}.commit`),
    branch: r['branch'] === null ? null : str(r['branch'], `${what}.branch`),
    doing: doing as GitOperation | null,
    conflicts: count(r['conflicts'], `${what}.conflicts`),
    newFilesLeftOut: count(r['newFilesLeftOut'], `${what}.newFilesLeftOut`),
    ...(r['prefix'] === undefined ? {} : { prefix: str(r['prefix'], `${what}.prefix`) }),
    ...(r['worktree'] === undefined ? {} : { worktree: str(r['worktree'], `${what}.worktree`) }),
  };
}

function parseLaterPages(value: unknown, what: string): DecimalU64[] {
  const pages = array(value, what);
  if (pages.length === 0 || pages.length > LATER_PAGES_MAX) {
    throw new ModelError(`${what} must hold 1 to ${LATER_PAGES_MAX} result IDs`);
  }
  return pages.map((id) => parseDecimalU64(id));
}

const PAGE_REFUSALS: readonly string[] = ['not_paged', 'not_offered', 'busy', 'full', 'not_runnable'];

function parsePageRequested(r: Record<string, unknown>, hostId: string): PageRequested {
  const base = {
    kind: 'page_requested' as const,
    hostId,
    nativeSession: parseDecimalU64(r['nativeSession']),
    request: parseDecimalU64(r['request']),
    space: str(r['space'], 'page reply.space'),
    panel: str(r['panel'], 'page reply.panel'),
  };
  return { ...base, ...parsePageOutcome(r) };
}

function parsePageOutcome(r: Record<string, unknown>): PageOutcome {
  switch (r['outcome']) {
    case 'published':
      return { outcome: 'published', resultId: parseDecimalU64(r['resultId']) };
    case 'superseded':
      return { outcome: 'superseded' };
    case 'failed':
      return {
        outcome: 'failed',
        code: str(r['code'], 'page reply.code'), message: str(r['message'], 'page reply.message'),
      };
    case 'refused': {
      const code = str(r['code'], 'page reply.code');
      if (!PAGE_REFUSALS.includes(code)) throw new ModelError('invalid page refusal code');
      return {
        outcome: 'refused', code: code as Extract<PageOutcome, { outcome: 'refused' }>['code'],
        message: str(r['message'], 'page reply.message'),
      };
    }
    default:
      throw new ModelError('invalid page reply outcome');
  }
}

function parsePlugin(value: unknown, what: string): PluginPanel | null {
  if (value === null || value === undefined) return null;
  const r = asRecord(value, what);
  const selectionEmpty = omittedFalse(r['selectionEmpty'], `${what}.selectionEmpty`);
  if (selectionEmpty && r['announcement'] !== null) {
    throw new ModelError(`${what}.announcement must be null when selectionEmpty is true`);
  }
  const failedGeneration = r['failedGeneration'];
  if (failedGeneration !== undefined && r['announcement'] !== null) {
    throw new ModelError(`${what}.failedGeneration needs a null announcement`);
  }
  const sourceApproval = r['sourceApproval'];
  return {
    reference: str(r['reference'], `${what}.reference`),
    kind: parsePanelKind(r['kind'], `${what}.kind`),
    refresh: parseRefresh(r['refresh'], `${what}.refresh`),
    manifestHash: nullableStr(r['manifestHash'], `${what}.manifestHash`),
    announcement: parseAnnouncement(r['announcement'], `${what}.announcement`),
    selectionEmpty,
    ...(failedGeneration === undefined ? {} : { failedGeneration: parseDecimalU64(failedGeneration) }),
    ...(sourceApproval === undefined ? {} : { sourceApproval: parsePluginTarget(sourceApproval) }),
    ...(r['worktree'] === undefined ? {} : { worktree: str(r['worktree'], `${what}.worktree`) }),
    ...(r['topics'] === undefined ? {} : { topics: str(r['topics'], `${what}.topics`) }),
  };
}

function parseRecordsDescriptor(value: unknown, what: string): RecordsDescriptor {
  const descriptor = parseDescriptor(value);
  if (descriptor === null) throw new ModelError(`${what} is not a result descriptor`);
  return descriptor;
}

/**
 * A result, with the daemon's lengths of its records and envelope (`recordBytes`, `envelopeBytes`
 * beside it) when they came and fit; without them a log counts what it parsed.
 */
function parseRecordsResult(value: unknown, what: string, recordBytes: unknown, envelopeBytes: unknown): RecordsResult {
  const result = parseResult(value);
  if (result === null) throw new ModelError(`${what} is not a result`);
  const raw = Array.isArray(value) ? value : (value as { records: unknown[] }).records;
  if (noteRecordBytes(raw, recordBytes) && Number.isSafeInteger(envelopeBytes) && (envelopeBytes as number) >= 0) {
    result.envelopeBytes = envelopeBytes as number;
  }
  return result;
}

function parseFollowedFile(value: unknown, what: string): FollowedFile {
  const r = asRecord(value, what);
  const problem = r['problem'];
  return {
    path: str(r['path'], `${what}.path`),
    ...(problem === undefined ? {} : { problem: str(problem, `${what}.problem`) }),
  };
}

function parsePage(value: unknown, what: string): PageSummary {
  const r = asRecord(value, what);
  const texts = (key: string) => array(r[key], `${what}.${key}`).map((text, i) => str(text, `${what}.${key}[${i}]`));
  const ask = PAGE_ASKS.find((known) => known === r['ask']) ?? null;
  // A reason this app doesn't know still means that the page may not load.
  if (ask === null && r['ask'] !== null) throw new ModelError(`${what}.ask is unknown`);
  const plugin = r['plugin'] === undefined ? null : asRecord(r['plugin'], `${what}.plugin`);
  if (typeof r['madeHere'] !== 'boolean') throw new ModelError(`${what}.madeHere must be a boolean`);
  return {
    version: nullableStr(r['version'], `${what}.version`),
    hosts: texts('hosts'),
    files: parseDecimalU64(r['files']),
    bytes: parseDecimalU64(r['bytes']),
    madeHere: r['madeHere'],
    ask,
    newHosts: texts('newHosts'),
    changed: texts('changed'),
    changedMore: parseDecimalU64(r['changedMore']),
    problem: nullableStr(r['problem'], `${what}.problem`),
    ...(plugin === null ? {} : { plugin: { withoutPages: nullableStr(plugin['withoutPages'], `${what}.plugin.withoutPages`) } }),
  };
}

function parseSummary(value: unknown, what: string): PanelSummary {
  const r = asRecord(value, what);
  const file = r['file'];
  return {
    id: str(r['id'], `${what}.id`),
    title: nullableStr(r['title'], `${what}.title`),
    renderer: renderer(r['renderer'], `${what}.renderer`),
    revision: parseDecimalU64(r['revision']),
    state: panelState(r['state'], `${what}.state`),
    error: parseError(r['error'], `${what}.error`),
    createdBy: parseCreatedBy(r['createdBy'], `${what}.createdBy`),
    lifetime: parseLifetime(r['lifetime'], `${what}.lifetime`),
    plugin: parsePlugin(r['plugin'], `${what}.plugin`),
    ...(file === undefined ? {} : { file: parseFollowedFile(file, `${what}.file`) }),
    ...(r['page'] === undefined ? {} : { page: parsePage(r['page'], `${what}.page`) }),
  };
}

function parseClosed(value: unknown, what: string): ClosedPanel {
  const r = asRecord(value, what);
  return {
    id: str(r['id'], `${what}.id`),
    title: nullableStr(r['title'], `${what}.title`),
    renderer: renderer(r['renderer'], `${what}.renderer`),
  };
}

function parseSkipped(value: unknown, what: string): SkippedPanel {
  const r = asRecord(value, what);
  return { panel: str(r['panel'], `${what}.panel`), reason: str(r['reason'], `${what}.reason`) };
}

function parseList(value: unknown): PanelList {
  const r = asRecord(value, 'panel list');
  return {
    space: str(r['space'], 'panel list.space'),
    panels: array(r['panels'], 'panel list.panels').map((p, i) =>
      parseSummary(p, `panel list.panels[${i}]`),
    ),
    closedPanels: array(r['closedPanels'], 'panel list.closedPanels').map((c, i) =>
      parseClosed(c, `panel list.closedPanels[${i}]`),
    ),
    skipped: array(r['skipped'], 'panel list.skipped').map((s, i) =>
      parseSkipped(s, `panel list.skipped[${i}]`),
    ),
    error: nullableStr(r['error'], 'panel list.error'),
  };
}

function parseContent(value: unknown): PanelContent {
  const r = asRecord(value, 'panel content');
  const next = r['next'] === undefined ? undefined : partOffset(r['next'], 'panel content.next');
  return {
    space: str(r['space'], 'panel content.space'),
    id: str(r['id'], 'panel content.id'),
    revision: parseDecimalU64(r['revision']),
    renderer: renderer(r['renderer'], 'panel content.renderer'),
    source: str(r['source'], 'panel content.source'),
    state: panelState(r['state'], 'panel content.state'),
    error: parseError(r['error'], 'panel content.error'),
    descriptor:
      r['descriptor'] === null || r['descriptor'] === undefined
        ? null
        : parseRecordsDescriptor(r['descriptor'], 'panel content.descriptor'),
    result:
      r['result'] === null || r['result'] === undefined
        ? null
        : parseRecordsResult(r['result'], 'panel content.result', r['recordBytes'], r['envelopeBytes']),
    ...(next === undefined ? {} : { next }),
  };
}

function parseResultContent(value: unknown): PanelResultContent {
  const r = asRecord(value, 'panel result');
  return {
    space: str(r['space'], 'panel result.space'),
    panel: str(r['panel'], 'panel result.panel'),
    resultId: parseDecimalU64(r['resultId']),
    descriptorHash: str(r['descriptorHash'], 'panel result.descriptorHash'),
    kindHash: r['kindHash'] === null ? null : kindHash(r['kindHash'], 'panel result.kindHash'),
    descriptor: parseRecordsDescriptor(r['descriptor'], 'panel result.descriptor'),
    result: parseRecordsResult(r['result'], 'panel result.result', r['recordBytes'], r['envelopeBytes']),
    appended: parseDecimalU64(r['appended']),
    linesDropped: parseDecimalU64(r['linesDropped']),
    ...(r['stream'] === undefined ? {} : { stream: parseResultStream(r['stream']) }),
  };
}

function parseResultStream(value: unknown): ResultStream {
  const r = asRecord(value, 'panel result.stream');
  return {
    live: bool(r['live'], 'panel result.stream.live'),
    pointsSkipped: parseDecimalU64(r['pointsSkipped']),
    updatedMs: r['updatedMs'] === undefined ? null : count(r['updatedMs'], 'panel result.stream.updatedMs'),
  };
}

/** An append's records, with the daemon's length of each noted when `recordBytes` came and fits. */
function parseAppendRecords(value: unknown, recordBytes: unknown): JsonObject[] {
  const records = array(value, 'panels event.records').map((item, i) => asRecord(item, `panels event.records[${i}]`));
  noteRecordBytes(records, recordBytes);
  return records;
}

function strings(value: unknown, what: string): string[] {
  return array(value, what).map((item, i) => str(item, `${what}[${i}]`));
}

function parseParam(value: unknown, what: string): ManifestParam {
  const r = asRecord(value, what);
  const from = r['from'];
  if (from !== 'panel' && from !== 'setting' && from !== 'default') {
    throw new ModelError(`${what}.from must be "panel", "setting" or "default"`);
  }
  return {
    name: str(r['name'], `${what}.name`),
    value: r['value'],
    from,
    setting: nullableStr(r['setting'], `${what}.setting`),
  };
}

function parseExecutionManifest(value: unknown): ExecutionManifest {
  const r = asRecord(value, 'execution manifest');
  return {
    space: str(r['space'], 'execution manifest.space'),
    panel: str(r['panel'], 'execution manifest.panel'),
    manifestHash: str(r['manifestHash'], 'execution manifest.manifestHash'),
    approved: bool(r['approved'], 'execution manifest.approved'),
    manifest: str(r['manifest'], 'execution manifest.manifest'),
    params: array(r['params'], 'execution manifest.params').map((p, i) =>
      parseParam(p, `execution manifest.params[${i}]`),
    ),
    unapprovedSettings: strings(r['unapprovedSettings'], 'execution manifest.unapprovedSettings'),
    also: strings(r['also'], 'execution manifest.also'),
    everySpace: bool(r['everySpace'], 'execution manifest.everySpace'),
  };
}

function scalar(value: unknown, what: string): ScalarValue {
  if (typeof value === 'string' || typeof value === 'boolean') return value;
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  throw new ModelError(`${what} must be a string, a finite number or a boolean`);
}

function nullableScalar(value: unknown, what: string): ScalarValue | null {
  return value === null ? null : scalar(value, what);
}

function nullableNumber(value: unknown, what: string): number | null {
  if (value === null) return null;
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    throw new ModelError(`${what} must be a finite number or null`);
  }
  return value;
}

function paramType(value: unknown, what: string): ParamType {
  if (value !== 'string' && value !== 'integer' && value !== 'number' && value !== 'boolean') {
    throw new ModelError(`${what} must be "string", "integer", "number" or "boolean"`);
  }
  return value;
}

function stringFormat(value: unknown, what: string): StringFormat | null {
  if (value === null) return null;
  if (value !== 'date_time' && value !== 'uri') {
    throw new ModelError(`${what} must be "date_time", "uri" or null`);
  }
  return value;
}

function parseParamListing(value: unknown, what: string): ParamListing {
  const r = asRecord(value, what);
  const enumValues = r['enum'];
  return {
    name: str(r['name'], `${what}.name`),
    kind: paramType(r['type'], `${what}.type`),
    title: nullableStr(r['title'], `${what}.title`),
    description: nullableStr(r['description'], `${what}.description`),
    required: bool(r['required'], `${what}.required`),
    default: nullableScalar(r['default'], `${what}.default`),
    enumValues:
      enumValues === null
        ? null
        : array(enumValues, `${what}.enum`).map((item, i) => scalar(item, `${what}.enum[${i}]`)),
    constValue: nullableScalar(r['const'], `${what}.const`),
    minimum: nullableNumber(r['minimum'], `${what}.minimum`),
    maximum: nullableNumber(r['maximum'], `${what}.maximum`),
    minLength: nullableCount(r['minLength'], `${what}.minLength`),
    maxLength: nullableCount(r['maxLength'], `${what}.maxLength`),
    pattern: nullableStr(r['pattern'], `${what}.pattern`),
    format: stringFormat(r['format'], `${what}.format`),
    setting: nullableStr(r['setting'], `${what}.setting`),
  };
}

function parsePanelType(value: unknown, what: string): PanelTypeListing {
  const r = asRecord(value, what);
  return {
    reference: str(r['reference'], `${what}.reference`),
    panelType: str(r['panelType'], `${what}.panelType`),
    title: str(r['title'], `${what}.title`),
    produces: str(r['produces'], `${what}.produces`),
    ...(r['fills'] === undefined ? {} : { fills: str(r['fills'], `${what}.fills`) }),
    params: array(r['params'], `${what}.params`).map((p, i) =>
      parseParamListing(p, `${what}.params[${i}]`),
    ),
  };
}

function parsePluginEntry(value: unknown, what: string): PluginEntry {
  const r = asRecord(value, what);
  const scope = r['scope'];
  if (scope !== 'host' && scope !== 'project') {
    throw new ModelError(`${what}.scope must be "host" or "project"`);
  }
  const availability = r['availability'];
  if (
    availability !== 'available' &&
    availability !== 'plugin_unavailable' &&
    availability !== 'lockfile_mismatch' &&
    availability !== 'lockfile_unusable'
  ) {
    throw new ModelError(
      `${what}.availability must be "available", "plugin_unavailable", "lockfile_mismatch" or "lockfile_unusable"`,
    );
  }
  return {
    name: str(r['name'], `${what}.name`),
    major: count(r['major'], `${what}.major`),
    release: str(r['release'], `${what}.release`),
    scope,
    description: nullableStr(r['description'], `${what}.description`),
    availability,
    message: nullableStr(r['message'], `${what}.message`),
    types: array(r['types'], `${what}.types`).map((t, i) => parsePanelType(t, `${what}.types[${i}]`)),
  };
}

function parseSettingsListing(value: unknown, what: string): SettingsListing {
  const r = asRecord(value, what);
  const state = r['state'];
  if (state !== 'loading' && state !== 'missing' && state !== 'loaded' && state !== 'unusable') {
    throw new ModelError(`${what}.state must be "loading", "missing", "loaded" or "unusable"`);
  }
  const values = new Map<string, ScalarValue>();
  for (const [key, setting] of Object.entries(asRecord(r['values'], `${what}.values`))) {
    values.set(key, scalar(setting, `${what}.values.${key}`));
  }
  return { state, values, reason: nullableStr(r['reason'], `${what}.reason`) };
}

function parseSpacePlugins(value: unknown): SpacePlugins {
  const r = asRecord(value, 'space plugins');
  return {
    space: str(r['space'], 'space plugins.space'),
    plugins: array(r['plugins'], 'space plugins.plugins').map((p, i) =>
      parsePluginEntry(p, `space plugins.plugins[${i}]`),
    ),
    skipped: array(r['skipped'], 'space plugins.skipped').map((s, i) => {
      const skipped = asRecord(s, `space plugins.skipped[${i}]`);
      return {
        plugin: str(skipped['plugin'], `space plugins.skipped[${i}].plugin`),
        reason: str(skipped['reason'], `space plugins.skipped[${i}].reason`),
      };
    }),
    settings: parseSettingsListing(r['settings'], 'space plugins.settings'),
  };
}

export function parsePanelsChanged(json: unknown): PanelsChanged {
  const r = asRecord(json, 'panels event');
  const hostId = str(r['hostId'], 'panels event.hostId');
  switch (r['kind']) {
    case 'list':
      return {
        kind: 'list',
        hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        request: r['request'] === null ? null : parseDecimalU64(r['request']),
        list: parseList(r['list']),
      };
    case 'panel':
      return {
        kind: 'panel',
        hostId,
        request: parseDecimalU64(r['request']),
        panel: parseContent(r['panel']),
      };
    case 'result':
      return {
        kind: 'result',
        hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        request: parseDecimalU64(r['request']),
        result: parseResultContent(r['result']),
      };
    case 'kind':
      return {
        kind: 'kind',
        hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        request: parseDecimalU64(r['request']),
        hash: r['hash'],
        definitionJson: r['definitionJson'],
      };
    case 'changes_reviews':
      return {
        kind: 'changes_reviews',
        hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        reviews: {
          space: str(r['space'], 'panels event.space'),
          branch: nullableStr(r['branch'], 'panels event.branch'),
          view: r['view'] === null ? null : parseDetailView(r['view']),
          error: parseError(r['error'], 'panels event.error'),
          worktrees: array(r['worktrees'], 'panels event.worktrees').map((each, i) => {
            const what = `panels event.worktrees[${String(i)}]`;
            const one = asRecord(each, what);
            return {
              worktree: str(one['worktree'], `${what}.worktree`),
              branch: nullableStr(one['branch'], `${what}.branch`),
              view: one['view'] === null ? null : parseDetailView(one['view']),
              error: parseError(one['error'], `${what}.error`),
            };
          }),
        },
      };
    case 'manifest':
      return {
        kind: 'manifest',
        hostId,
        request: parseDecimalU64(r['request']),
        manifest: parseExecutionManifest(r['manifest']),
      };
    case 'approved':
      return {
        kind: 'approved',
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'panels event.space'),
        panel: str(r['panel'], 'panels event.panel'),
        manifestHash: str(r['manifestHash'], 'panels event.manifestHash'),
      };
    case 'closed':
    case 'pinned':
    case 'reopened':
      return {
        kind: r['kind'],
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'panels event.space'),
        panel: str(r['panel'], 'panels event.panel'),
      };
    case 'space_plugins':
      return {
        kind: 'space_plugins',
        hostId,
        request: r['request'] === null ? null : parseDecimalU64(r['request']),
        plugins: parseSpacePlugins(r['plugins']),
      };
    case 'created':
      return {
        kind: 'created',
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'panels event.space'),
        panel: str(r['panel'], 'panels event.panel'),
      };
    case 'files':
      return {
        kind: 'files',
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'panels event.space'),
        files: array(r['files'], 'panels event.files').map((file, i) => str(file, `panels event.files[${String(i)}]`)),
        truncated: bool(r['truncated'], 'panels event.truncated'),
      };
    case 'file_base':
      return {
        kind: 'file_base',
        hostId,
        request: parseDecimalU64(r['request']),
        path: str(r['path'], 'panels event.path'),
        base: r['base'] === null ? null : str(r['base'], 'panels event.base'),
        commit: r['commit'] === null ? null : str(r['commit'], 'panels event.commit'),
        result: parseBaseResult(r['result']),
      };
    case 'snippet':
      return {
        kind: 'snippet',
        hostId,
        request: parseDecimalU64(r['request']),
        result: parseSnippetResult(r['result']),
      };
    case 'worktrees':
      return { kind: 'worktrees', hostId, request: parseDecimalU64(r['request']), result: parseWorktrees(r['result']) };
    case 'worktree_count':
      return { kind: 'worktree_count', hostId, request: parseDecimalU64(r['request']), result: parseWorktreeCount(r['result']) };
    case 'worktree_chosen':
      return { kind: 'worktree_chosen', hostId, request: parseDecimalU64(r['request']), result: parseWorktreeChosen(r['result']) };
    case 'setting_saved':
      return {
        kind: 'setting_saved',
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'panels event.space'),
        key: str(r['key'], 'panels event.key'),
        approved: bool(r['approved'], 'panels event.approved'),
      };
    case 'error':
      return {
        kind: 'error',
        hostId,
        request: parseDecimalU64(r['request']),
        code: str(r['code'], 'panels event.code'),
        message: str(r['message'], 'panels event.message'),
      };
    case 'append':
      return {
        kind: 'append',
        hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        space: str(r['space'], 'panels event.space'),
        panel: str(r['panel'], 'panels event.panel'),
        resultId: parseDecimalU64(r['resultId']),
        fromSeq: parseDecimalU64(r['fromSeq']),
        records: parseAppendRecords(r['records'], r['recordBytes']),
        linesDropped: parseDecimalU64(r['linesDropped']),
        ...(r['kept'] === undefined ? {} : { kept: parseDecimalU64(r['kept']) }),
        ...(r['updatedMs'] === undefined ? {} : { updatedMs: count(r['updatedMs'], 'panels event.updatedMs') }),
      };
    case 'replace':
      return {
        kind: 'replace',
        hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        space: str(r['space'], 'panels event.space'),
        panel: str(r['panel'], 'panels event.panel'),
        resultId: parseDecimalU64(r['resultId']),
        seq: parseDecimalU64(r['seq']),
        records: array(r['records'], 'panels event.records').map((item, i) => asRecord(item, `panels event.records[${i}]`)),
        updatedMs: count(r['updatedMs'], 'panels event.updatedMs'),
      };
    case 'stream_state':
      return {
        kind: 'stream_state',
        hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        space: str(r['space'], 'panels event.space'),
        panel: str(r['panel'], 'panels event.panel'),
        resultId: parseDecimalU64(r['resultId']),
        live: bool(r['live'], 'panels event.live'),
        linesDropped: parseDecimalU64(r['linesDropped']),
        pointsSkipped: parseDecimalU64(r['pointsSkipped']),
      };
    case 'disconnected':
      return { kind: 'disconnected', hostId, nativeSession: parseDecimalU64(r['nativeSession']) };
    case 'page_requested':
      return parsePageRequested(r, hostId);
    case 'thread':
      return {
        kind: 'thread',
        hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        space: str(r['space'], 'panels event.space'),
        panel: str(r['panel'], 'panels event.panel'),
        thread: r['thread'] === null ? null : parsePanelThread(r['thread']),
      };
    case 'thread_done':
      return {
        kind: 'thread_done',
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'panels event.space'),
        panel: str(r['panel'], 'panels event.panel'),
        id: r['id'] === null ? null : parseDecimalU64(r['id']),
        differs: r['differs'] === true,
      };
    case 'selection_reply': {
      const base = {
        kind: 'selection_reply' as const, hostId,
        nativeSession: parseDecimalU64(r['nativeSession']),
        space: str(r['space'], 'selection reply.space'),
        mutation: str(r['mutation'], 'selection reply.mutation'),
        key: str(r['key'], 'selection reply.key'),
      };
      const outcome = r['outcome'];
      if (outcome === 'applied' || outcome === 'ignored') {
        return { ...base, outcome, valueJson: r['valueJson'] === null ? null : str(r['valueJson'], 'selection reply.valueJson') };
      }
      if (outcome === 'refused' || outcome === 'unavailable') {
        return { ...base, outcome, code: str(r['code'], 'selection reply.code'), message: str(r['message'], 'selection reply.message') };
      }
      throw new ModelError('invalid selection reply outcome');
    }
    case 'selection_cleared': {
      const reason = r['reason'];
      if (reason !== 'no_setter' && reason !== 'schema_changed' && reason !== 'schema_disagreement') {
        throw new ModelError('invalid selection clear reason');
      }
      return {
        kind: 'selection_cleared', hostId, nativeSession: parseDecimalU64(r['nativeSession']),
        space: str(r['space'], 'selection clear.space'), key: str(r['key'], 'selection clear.key'), reason,
      };
    }
    default:
      throw new ModelError('panels event.kind must be "list", "panel", "result", "kind", "manifest", "approved", "closed", "pinned", "reopened", "space_plugins", "created", "files", "file_base", "snippet", "worktrees", "worktree_count", "worktree_chosen", "setting_saved", "error", "append", "replace", "stream_state", "changes_reviews" or "disconnected"');
  }
}

/** Where a later part of a text starts, in bytes. */
function partOffset(value: unknown, at: string): number {
  if (typeof value === 'number' && Number.isSafeInteger(value) && value > 0) return value;
  throw new Error(`${at}: expected a byte offset`);
}

const WORKTREE_AT = 'panels event.result';

const worktreeProblem = (r: Record<string, unknown>): WorktreeProblem => {
  if (r['type'] !== 'problem') throw new ModelError(`${WORKTREE_AT}.type is not known`);
  return { type: 'problem', code: str(r['code'], `${WORKTREE_AT}.code`), message: str(r['message'], `${WORKTREE_AT}.message`) };
};

function parseWorktrees(value: unknown): WorktreesResult {
  const r = asRecord(value, WORKTREE_AT);
  if (r['type'] !== 'list') return worktreeProblem(r);
  return {
    type: 'list',
    worktrees: array(r['worktrees'], `${WORKTREE_AT}.worktrees`).map((each, i): Worktree => {
      const what = `${WORKTREE_AT}.worktrees[${String(i)}]`;
      const worktree = asRecord(each, what);
      return {
        path: str(worktree['path'], `${what}.path`),
        branch: nullableStr(worktree['branch'], `${what}.branch`),
        commit: nullableStr(worktree['commit'], `${what}.commit`),
        changedMs: worktree['changedMs'] === null ? null : count(worktree['changedMs'], `${what}.changedMs`),
        locked: omittedFalse(worktree['locked'], `${what}.locked`),
        own: omittedFalse(worktree['own'], `${what}.own`),
      };
    }),
    leftOut: count(r['leftOut'], `${WORKTREE_AT}.leftOut`),
  };
}

function parseWorktreeCount(value: unknown): WorktreeCount {
  const r = asRecord(value, WORKTREE_AT);
  if (r['type'] === 'stopped') return { type: 'stopped' };
  if (r['type'] !== 'count') return worktreeProblem(r);
  return {
    type: 'count',
    files: r['files'] === null ? null : count(r['files'], `${WORKTREE_AT}.files`),
    changedMs: r['changedMs'] === null ? null : count(r['changedMs'], `${WORKTREE_AT}.changedMs`),
  };
}

function parseWorktreeChosen(value: unknown): { type: 'chosen' } | WorktreeProblem {
  const r = asRecord(value, WORKTREE_AT);
  return r['type'] === 'chosen' ? { type: 'chosen' } : worktreeProblem(r);
}

function parseSnippetResult(value: unknown): SnippetResult {
  const at = 'panels event.result';
  const r = asRecord(value, at);
  const line = (name: string): number => {
    const found = r[name];
    if (typeof found === 'number' && Number.isSafeInteger(found) && found > 0) return found;
    throw new ModelError(`${at}.${name} must be a line number`);
  };
  switch (r['type']) {
    case 'lines': {
      const from = r['from'];
      if (from !== 'project' && from !== 'github') throw new ModelError(`${at}.from must be "project" or "github"`);
      return {
        type: 'lines',
        first: line('first'),
        last: line('last'),
        from,
        lines: array(r['lines'], `${at}.lines`).map((text, i) => str(text, `${at}.lines[${String(i)}]`)),
      };
    }
    case 'problem':
      return {
        type: 'problem',
        code: str(r['code'], `${at}.code`),
        message: str(r['message'], `${at}.message`),
        ...(r['target'] === undefined ? {} : { target: parsePluginTarget(r['target']) }),
      };
    default:
      throw new ModelError(`${at}.type must be "lines" or "problem"`);
  }
}

function parseBaseResult(value: unknown): FileBasePart['result'] {
  const at = 'panels event.result';
  const r = asRecord(value, at);
  switch (r['type']) {
    case 'same':
    case 'absent':
      return { type: r['type'] };
    case 'text':
      return {
        type: 'text',
        blob: str(r['blob'], `${at}.blob`),
        part: str(r['part'], `${at}.part`),
        next: r['next'] === undefined ? null : partOffset(r['next'], `${at}.next`),
      };
    case 'problem':
      return { type: 'problem', code: str(r['code'], `${at}.code`), message: str(r['message'], `${at}.message`) };
    default:
      throw new ModelError(`${at}.type must be "same", "text", "absent" or "problem"`);
  }
}

export function isLoadingList(list: PanelList): boolean {
  return list.panels.length === 0 && list.skipped.length === 0 && list.error === PANELS_LOADING;
}

export type PanelEntry =
  | { kind: 'loading' }
  | { kind: 'missing' }
  | { kind: 'skipped'; reason: string }
  | { kind: 'listed'; summary: PanelSummary };

/** What the space's panel list says about one tab ID. A null list is one not yet received. */
export function panelEntry(list: PanelList | null, id: string): PanelEntry {
  if (list === null) return { kind: 'loading' };
  const summary = list.panels.find((panel) => panel.id === id);
  if (summary !== undefined && summary.state !== 'removed') return { kind: 'listed', summary };
  const skipped = list.skipped.find((entry) => entry.panel === id);
  if (skipped !== undefined) return { kind: 'skipped', reason: skipped.reason };
  return { kind: 'missing' };
}

/** The closed panel's title, or else its ID. */
export function closedPanelLabel(list: PanelList | null, id: string): string {
  return list?.closedPanels.find((panel) => panel.id === id)?.title ?? id;
}

/**
 * What to call the worktree a Local changes panel shows, or null for the space's own folder: its
 * branch as the newest result has it, else its folder's name.
 */
export function worktreeName(plugin: PluginPanel | null | undefined): string | null {
  if (plugin?.worktree === undefined) return null;
  const changes = plugin.announcement?.changes;
  const branch = changes !== undefined && changes.worktree === plugin.worktree ? changes.branch : null;
  return displayCell(branch ?? folderName(plugin.worktree));
}

/** The panel's title, or its ID as code when it has none. The worktree it shows follows. */
export function panelLabelMarked({ id, title, plugin }: PanelSummary): MarkedText {
  const worktree = worktreeName(plugin);
  if (worktree === null) return title ?? [{ code: id }];
  return [title ?? { code: id }, ` · ${worktree}`];
}

/** The listed panel's title, or the ID when it has none or is not listed. The worktree it shows follows. */
export function tabLabel(list: PanelList | null, id: string): string {
  const entry = panelEntry(list, id);
  return entry.kind === 'listed' ? plainText(panelLabelMarked(entry.summary)) : id;
}

/** `tabLabel`, with a bare panel ID marked as code. */
export function tabLabelMarked(list: PanelList | null, id: string): MarkedText {
  const entry = panelEntry(list, id);
  return entry.kind === 'listed' ? panelLabelMarked(entry.summary) : [{ code: id }];
}

/**
 * The selected space's panels as the shell holds them. `session` goes up each time the host's
 * connection ends; it is not the terminal stream's epoch.
 */
export interface SpacePanelsView {
  nativeSession?: DecimalU64;
  session: number;
  connected: boolean;
  list: PanelList | null;
  /**
   * Whether `list` says which panels are gone, so view state may be pruned against it: it is the
   * newest list of a live connection, not a held or loading one, and it carries no listing error, so
   * nothing failed to list or was trimmed to fit a frame.
   */
  authoritative: boolean;
}

/** A failed panel call: a fetch, a close, a pin, a reopen, a create or a setting save. `code` is the daemon's error code, if it sent one. */
export class PanelRequestError extends Error {
  readonly code: string | null;

  constructor(code: string | null, message: string) {
    super(message);
    this.name = 'PanelRequestError';
    this.code = code;
  }
}

export const PANEL_FETCH_TIMEOUT_MS = 30_000;
/** A page run waits in the loader queue, then runs for up to 10 s plus its grace, or 33 s in all for a panel type with a longer time limit. That one can also wait behind other long runs: after about three of them this gives up, and the page may still come. */
export const PAGE_REQUEST_TIMEOUT_MS = 120_000;
/** Asking for a file at the base waits for the host's running git, then for its own, each up to 30 s. */
export const FILE_BASE_TIMEOUT_MS = 90_000;
/** A count makes way for every read and check of the host's. */
export const WORKTREE_COUNT_TIMEOUT_MS = 180_000;
export const EARLY_PANEL_REPLY_LIMIT = 32;

type ReplyEvent = Exclude<PanelsChanged, { kind: 'list' | 'space_plugins' | 'disconnected' | 'append' | 'replace' | 'stream_state' | 'selection_reply' | 'selection_cleared' | 'thread' | 'changes_reviews' }>;

interface PendingWait {
  hostId: string;
  resolve: (event: ReplyEvent) => void;
  reject: (error: PanelRequestError) => void;
  timer: ReturnType<typeof setTimeout>;
}

function replyKey(hostId: string, request: DecimalU64): string {
  return JSON.stringify([hostId, request]);
}

/**
 * Matches each reply to a `get_panel`, `get_panel_result`, `get_kind`, `get_execution_manifest`, `approve_panel`,
 * `close_panel`, `pin_panel`, `reopen_panel`, `create_and_place`, `save_setting`, `request_page`, `send_panel_request`,
 * `save_panel_draft` or `act_on_panel_thread` request to the call that waits for it, whichever of the two comes first.
 */
export class PanelReplies {
  private readonly pending = new Map<string, PendingWait>();
  private readonly early = new Map<string, ReplyEvent>();

  /**
   * Resolves with the panel a `get_panel` request asked for. `timeoutMs` is what is left of
   * `totalMs`, the time the timeout's message names.
   */
  async wait(
    hostId: HostId | string,
    request: DecimalU64,
    timeoutMs?: number,
    totalMs?: number,
  ): Promise<PanelContent> {
    const event = await this.waitEvent(hostId, request, timeoutMs, totalMs);
    if (event.kind === 'panel') return event.panel;
    throw unexpectedReply();
  }

  /** Resolves with the result a `get_panel_result` request asked for. */
  async waitResult(hostId: HostId | string, request: DecimalU64): Promise<PanelResultContent> {
    const event = await this.waitEvent(hostId, request);
    if (event.kind === 'result') return event.result;
    throw unexpectedReply();
  }

  /** Validates the definition only after matching its host and request, including early replies. */
  async waitKind(hostId: HostId | string, request: DecimalU64, hash: string): Promise<JsonObject> {
    const event = await this.waitEvent(hostId, request);
    if (event.kind !== 'kind') throw unexpectedReply();
    const invalid = () => new PanelRequestError(null, 'the kind definition reply is invalid');
    if (!isKindHash(event.hash)) throw invalid();
    if (event.hash !== hash) {
      throw new PanelRequestError(null, 'the kind reply did not match the requested hash');
    }
    if (typeof event.definitionJson !== 'string') throw invalid();
    try {
      return asRecord(JSON.parse(event.definitionJson), 'kind definition');
    } catch {
      throw invalid();
    }
  }

  /** Resolves with the manifest a `get_execution_manifest` request asked for. */
  async waitManifest(hostId: HostId | string, request: DecimalU64): Promise<ExecutionManifest> {
    const event = await this.waitEvent(hostId, request);
    if (event.kind === 'manifest') return event.manifest;
    throw unexpectedReply();
  }

  /** Resolves when a `close_panel`, `pin_panel`, `reopen_panel` or `approve_panel` request is answered. */
  async waitDone(hostId: HostId | string, request: DecimalU64): Promise<void> {
    const event = await this.waitEvent(hostId, request);
    if (
      event.kind === 'closed' ||
      event.kind === 'pinned' ||
      event.kind === 'reopened' ||
      event.kind === 'approved'
    ) {
      return;
    }
    throw unexpectedReply();
  }

  /** Resolves with the ID of the panel a `create_and_place` made, or an `open_file` found or made. */
  async waitCreated(hostId: HostId | string, request: DecimalU64): Promise<string> {
    const event = await this.waitEvent(hostId, request);
    if (event.kind === 'created') return event.panel;
    throw unexpectedReply();
  }

  /** Resolves with the files a `list_files` request asked for. */
  async waitFiles(hostId: HostId | string, request: DecimalU64): Promise<ProjectFiles> {
    const event = await this.waitEvent(hostId, request);
    if (event.kind === 'files') return { files: event.files, truncated: event.truncated };
    throw unexpectedReply();
  }

  /** Resolves with one part of the answer to a `get_file_base`. `timeoutMs` is what is left of the whole wait. */
  async waitFileBase(hostId: HostId | string, request: DecimalU64, timeoutMs: number): Promise<FileBasePart> {
    const event = await this.waitEvent(hostId, request, timeoutMs, FILE_BASE_TIMEOUT_MS);
    if (event.kind === 'file_base') return { path: event.path, base: event.base, commit: event.commit, result: event.result };
    throw unexpectedReply();
  }

  /** Resolves with the answer to a `get_snippet`, which waits its turn at the host's git as a `get_file_base` does. */
  async waitSnippet(hostId: HostId | string, request: DecimalU64): Promise<SnippetResult> {
    const event = await this.waitEvent(hostId, request, FILE_BASE_TIMEOUT_MS, FILE_BASE_TIMEOUT_MS);
    if (event.kind === 'snippet') return event.result;
    throw unexpectedReply();
  }

  /** Resolves with the answer to a `list_worktrees`. The host does one thing with git at a time. */
  async waitWorktrees(hostId: HostId | string, request: DecimalU64): Promise<WorktreeList> {
    const event = await this.waitEvent(hostId, request, FILE_BASE_TIMEOUT_MS, FILE_BASE_TIMEOUT_MS);
    if (event.kind !== 'worktrees') throw unexpectedReply();
    if (event.result.type === 'problem') throw new PanelRequestError(event.result.code, event.result.message);
    return { worktrees: event.result.worktrees, leftOut: event.result.leftOut };
  }

  /** Resolves with the answer to a `count_worktree`, for which the host does everything else first. */
  async waitWorktreeCount(hostId: HostId | string, request: DecimalU64): Promise<WorktreeCount> {
    const event = await this.waitEvent(hostId, request, WORKTREE_COUNT_TIMEOUT_MS, WORKTREE_COUNT_TIMEOUT_MS);
    if (event.kind === 'worktree_count') return event.result;
    throw unexpectedReply();
  }

  /** Resolves when a `choose_worktree` is stored. */
  async waitWorktreeChosen(hostId: HostId | string, request: DecimalU64): Promise<void> {
    const event = await this.waitEvent(hostId, request, FILE_BASE_TIMEOUT_MS, FILE_BASE_TIMEOUT_MS);
    if (event.kind !== 'worktree_chosen') throw unexpectedReply();
    if (event.result.type === 'problem') throw new PanelRequestError(event.result.code, event.result.message);
  }

  /** Resolves when a `save_setting` request is answered; `approved` is false when the value was saved but its approval was not recorded. */
  async waitSettingSaved(hostId: HostId | string, request: DecimalU64): Promise<{ approved: boolean }> {
    const event = await this.waitEvent(hostId, request);
    if (event.kind === 'setting_saved') return { approved: event.approved };
    throw unexpectedReply();
  }

  /** Resolves when a panel request or thread action is stored: its ID, or `null`, and `differs`. */
  async waitThreadDone(hostId: HostId | string, request: DecimalU64): Promise<{ id: DecimalU64 | null; differs: boolean }> {
    const event = await this.waitEvent(hostId, request);
    if (event.kind === 'thread_done') return { id: event.id, differs: event.differs };
    throw unexpectedReply();
  }

  /** Resolves with how the host answered a `request_page`; rejects on an `error` reply, a disconnect or the timeout. */
  async waitPage(hostId: HostId | string, request: DecimalU64): Promise<PageOutcome> {
    const event = await this.waitEvent(hostId, request, PAGE_REQUEST_TIMEOUT_MS);
    if (event.kind !== 'page_requested') throw unexpectedReply();
    switch (event.outcome) {
      case 'published':
        return { outcome: 'published', resultId: event.resultId };
      case 'superseded':
        return { outcome: 'superseded' };
      case 'failed':
        return { outcome: 'failed', code: event.code, message: event.message };
      case 'refused':
        return { outcome: 'refused', code: event.code, message: event.message };
    }
  }

  private waitEvent(
    hostId: HostId | string,
    request: DecimalU64,
    timeoutMs: number = PANEL_FETCH_TIMEOUT_MS,
    totalMs: number = timeoutMs,
  ): Promise<ReplyEvent> {
    const key = replyKey(hostId, request);
    const buffered = this.early.get(key);
    if (buffered !== undefined) {
      this.early.delete(key);
      return settled(buffered);
    }
    const displaced = this.pending.get(key);
    if (displaced !== undefined) {
      clearTimeout(displaced.timer);
      this.pending.delete(key);
      displaced.reject(new PanelRequestError(null, 'Another request took this reply.'));
    }
    return new Promise<ReplyEvent>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(key);
        reject(noReply(totalMs));
      }, timeoutMs);
      this.pending.set(key, { hostId, resolve, reject, timer });
    });
  }

  onEvent(event: PanelsChanged): void {
    if (event.kind === 'list' || event.kind === 'space_plugins' || event.kind === 'append' || event.kind === 'replace' || event.kind === 'stream_state' || event.kind === 'selection_reply' || event.kind === 'selection_cleared' || event.kind === 'thread' || event.kind === 'changes_reviews') return;
    if (event.kind === 'disconnected') {
      for (const [key, wait] of [...this.pending]) {
        if (wait.hostId !== event.hostId) continue;
        clearTimeout(wait.timer);
        this.pending.delete(key);
        wait.reject(new PanelRequestError(null, 'The host disconnected.'));
      }
      for (const [key, buffered] of [...this.early]) {
        if (buffered.hostId === event.hostId) this.early.delete(key);
      }
      return;
    }
    const key = replyKey(event.hostId, event.request);
    const wait = this.pending.get(key);
    if (wait !== undefined) {
      clearTimeout(wait.timer);
      this.pending.delete(key);
      if (event.kind === 'error') wait.reject(new PanelRequestError(event.code, event.message));
      else wait.resolve(event);
      return;
    }
    this.early.delete(key);
    this.early.set(key, event);
    while (this.early.size > EARLY_PANEL_REPLY_LIMIT) {
      const oldest = this.early.keys().next();
      if (oldest.done === true) break;
      this.early.delete(oldest.value);
    }
  }
}

function settled(event: ReplyEvent): Promise<ReplyEvent> {
  return event.kind === 'error'
    ? Promise.reject(new PanelRequestError(event.code, event.message))
    : Promise.resolve(event);
}

function unexpectedReply(): PanelRequestError {
  return new PanelRequestError(null, 'The host sent an unexpected reply.');
}

export const PANEL_FETCHES_IN_FLIGHT = 4;

interface Waiting<T, A> {
  space: string;
  panel: string;
  arg: A;
  urgent: boolean;
  signal: AbortSignal | undefined;
  resolve: (content: T) => void;
  reject: (error: PanelRequestError) => void;
}

interface HostQueue<T, A> {
  inFlight: number;
  /** The panels with a call sent, where a panel has one at a time. */
  running: Set<string>;
  waiting: Waiting<T, A>[];
}

/** Why a call ended without its answer when a newer one, or nobody, wants it. */
export const superseded = (): PanelRequestError =>
  new PanelRequestError('superseded', 'A newer request replaced this one.');

export const noReply = (timeoutMs: number): PanelRequestError =>
  new PanelRequestError(null, `No reply from the host within ${timeoutMs / 1000} s.`);

function waitingKey(space: string, panel: string): string {
  return JSON.stringify([space, panel]);
}

/**
 * Keeps at most `limit` calls unsettled per host, `get_panel` calls for panel content and
 * `get_panel_result` calls (with the result ID as `A`) for results, so a screen of panel tiles never
 * has more replies outstanding than the daemon tolerates. The rest wait: urgent ones first, then
 * in call order. A waiting call is replaced by a newer one for the same panel; a sent one is not.
 *
 * With `onePerPanel`, a panel has one call sent at a time and a newer one waits for it. `send` can
 * ask `stopped` between its requests: whether a newer call waits, or the caller's signal is aborted.
 */
export class PanelFetchQueue<T = PanelContent, A = void> {
  private readonly hosts = new Map<string, HostQueue<T, A>>();

  constructor(
    private readonly send: (
      hostId: HostId,
      space: string,
      panel: string,
      arg: A,
      stopped: () => boolean,
    ) => Promise<T>,
    private readonly limit: number = PANEL_FETCHES_IN_FLIGHT,
    private readonly onePerPanel: boolean = false,
  ) {}

  /** A call whose `signal` is aborted while it waits is never sent. */
  fetch(hostId: HostId, space: string, panel: string, urgent: boolean, arg: A, signal?: AbortSignal): Promise<T> {
    const host = this.hostQueue(hostId);
    return new Promise<T>((resolve, reject) => {
      const call: Waiting<T, A> = { space, panel, arg, urgent, signal, resolve, reject };
      const key = waitingKey(space, panel);
      const at = host.waiting.findIndex((w) => waitingKey(w.space, w.panel) === key);
      const replaced = at < 0 ? undefined : host.waiting[at];
      if (replaced === undefined) {
        host.waiting.push(call);
      } else {
        call.urgent = urgent || replaced.urgent;
        host.waiting[at] = call;
        replaced.reject(superseded());
      }
      this.pump(hostId, host);
    });
  }

  /** The host's connection ended: its waiting calls fail; the sent ones fail with their replies. */
  disconnected(hostId: HostId): void {
    const host = this.hosts.get(hostId);
    if (host === undefined) return;
    const rejected = host.waiting;
    host.waiting = [];
    for (const call of rejected) call.reject(new PanelRequestError(null, 'The host disconnected.'));
  }

  inFlight(hostId: HostId): number {
    return this.hosts.get(hostId)?.inFlight ?? 0;
  }

  private hostQueue(hostId: HostId): HostQueue<T, A> {
    let host = this.hosts.get(hostId);
    if (host === undefined) {
      host = { inFlight: 0, running: new Set(), waiting: [] };
      this.hosts.set(hostId, host);
    }
    return host;
  }

  private pump(hostId: HostId, host: HostQueue<T, A>): void {
    const dropped = host.waiting.filter((call) => call.signal?.aborted === true);
    if (dropped.length > 0) {
      host.waiting = host.waiting.filter((call) => !dropped.includes(call));
      for (const call of dropped) call.reject(superseded());
    }
    while (host.inFlight < this.limit) {
      const ready = host.waiting.filter((call) => !host.running.has(waitingKey(call.space, call.panel)));
      const next = ready.find((call) => call.urgent) ?? ready[0];
      if (next === undefined) return;
      host.waiting.splice(host.waiting.indexOf(next), 1);
      const key = waitingKey(next.space, next.panel);
      host.inFlight += 1;
      if (this.onePerPanel) host.running.add(key);
      const stopped = (): boolean =>
        next.signal?.aborted === true || host.waiting.some((call) => waitingKey(call.space, call.panel) === key);
      const done = (): void => {
        host.inFlight -= 1;
        host.running.delete(key);
        this.pump(hostId, host);
      };
      let sent: Promise<T>;
      try {
        sent = this.send(hostId, next.space, next.panel, next.arg, stopped);
      } catch (cause) {
        sent = Promise.reject(cause);
      }
      sent.then(
        (content) => {
          done();
          next.resolve(content);
        },
        (cause: unknown) => {
          done();
          if (cause instanceof PanelRequestError) next.reject(cause);
          else next.reject(new PanelRequestError(null, cause instanceof Error ? cause.message : String(cause)));
        },
      );
    }
  }
}
