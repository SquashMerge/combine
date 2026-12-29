import { ExactNumber, type ExactValue, type ParsedManifest, type ParsedRead, jsonText, statusOf } from './approval';
import type { ExecutionManifest } from './panels';
import { shownStart } from './visibleText';

/**
 * What the approval sheet says in short sentences, drawn only from the parsed manifest and the reply
 * it came in. The names and values in it are the plugin's and the project's: data, never wording.
 */

/** Where a parameter's value comes from. */
export type ValueSource = { from: 'panel' } | { from: 'setting'; key: string } | { from: 'unknown' };

export interface SummaryValue {
  /** The parameters' names; none for a setting that is no parameter's value. */
  names: string[];
  value: ExactValue;
  source: ValueSource;
  /** The tabs it is for, where several are approved together and not all of them have it. */
  tabs?: readonly string[];
  /** The tabs that give it to a parameter, by its name, where not every tab the row is for does. */
  nameTabs?: ReadonlyMap<string, readonly string[]>;
}

/** Combine's own words for a selection it knows, or the key and the kind that sets it. */
export type Followed = ({ words: string } | { key: string; kind: string | null }) & { tabs?: readonly string[] };

export interface ApprovalSummary {
  /** The values of space settings nobody approved yet. */
  unapproved: SummaryValue[];
  /** The other values that aren't the plugin's own defaults, without an approved page size. */
  values: SummaryValue[];
  /** How many values are the plugin's own defaults. */
  defaults: number;
  follows: Followed[];
  /** The panel's kind, as `<plugin>@<major>/<kind>`, when it isn't one Combine has words for. */
  kind: string | null;
}

/** The names the shipped plugins use. Any other name is shown as written, so it can't pose as a sentence. */
const NAMES: ReadonlyMap<string, string> = new Map([
  ['repo', 'Repository'],
  ['assignee', 'Assignee'],
  ['page_size', 'Page size'],
  ['github_page_size', 'Page size for GitHub'],
  ['jira_page_size', 'Page size for Jira'],
  ['linear_page_size', 'Page size for Linear'],
  ['shared_page_size', 'Page size for all lists'],
  ['jira_project', 'Jira project'],
  ['jira_site', 'Jira site'],
  ['project', 'Project'],
  ['site', 'Site'],
  ['workspace', 'Workspace'],
  ['team', 'Team'],
]);

/** Combine's words for a parameter's name, or null for one it doesn't know. */
export const nameInWords = (name: string): string | null => NAMES.get(name) ?? null;

/** The space settings that only set how many rows a list loads, and the shipped plugins' names for them. */
const PAGE_SIZE_SETTINGS: ReadonlySet<string> = new Set([
  'paging.page_size', 'github.page_size', 'jira.page_size', 'linear.page_size',
]);
const PAGE_SIZE_NAMES: ReadonlySet<string> = new Set([
  'github_page_size', 'jira_page_size', 'linear_page_size', 'shared_page_size',
]);

/** Judged for approved settings only. A name alone proves nothing: any plugin can use it. */
const isPageSize = ({ names, value, source }: SummaryValue): boolean =>
  source.from === 'setting' && PAGE_SIZE_SETTINGS.has(source.key) && value instanceof ExactNumber
  && names.length > 0 && names.every((name) => PAGE_SIZE_NAMES.has(name));

/** The built-in kinds, which only Combine defines: what one holds needs no line of its own. */
const KNOWN_KINDS: ReadonlySet<string> = new Set([
  'issue-list', 'pr-list', 'issue-detail', 'pr-detail', 'checks', 'diff', 'branch-review',
].map((name) => `combine/${name}@1`));

const SELECTIONS: ReadonlyMap<string, { words: string; kind: string }> = new Map([
  ['selected_issue', { words: 'the selected issue', kind: 'combine@1/issue-list' }],
  ['selected_pr', { words: 'the selected pull request', kind: 'combine@1/pr-list' }],
]);

function isKnownKind(manifest: ParsedManifest): boolean {
  return manifest.kind !== null && KNOWN_KINDS.has(`${manifest.kind.id}@${manifest.kind.major}`);
}

function followed(read: ParsedRead, builtIn: boolean): Followed {
  const known = SELECTIONS.get(read.key);
  // Another plugin's kind can use the same key for something else.
  if (known !== undefined && (read.reference === null ? builtIn : read.reference.kind === known.kind)) {
    return { words: known.words };
  }
  return { key: read.key, kind: read.reference?.kind ?? null };
}

export function approvalSummary(execution: ExecutionManifest, manifest: ParsedManifest): ApprovalSummary {
  const settings = new Map(manifest.settings);
  const bySetting = new Map<string, string[]>();
  const values: SummaryValue[] = [];
  let defaults = 0;
  for (const [name, value] of manifest.params) {
    const status = statusOf(execution.params, name, value);
    const key = status?.from === 'setting' ? status.setting : null;
    const read = key === null ? undefined : settings.get(key);
    if (key !== null && read !== undefined && jsonText(read) === jsonText(value)) {
      const names = bySetting.get(key);
      if (names === undefined) bySetting.set(key, [name]);
      else names.push(name);
    } else if (status?.from === 'default') {
      defaults += 1;
    } else {
      values.push({ names: [name], value, source: { from: status?.from === 'panel' ? 'panel' : 'unknown' } });
    }
  }
  const unapproved: SummaryValue[] = [];
  for (const [key, value] of manifest.settings) {
    const row: SummaryValue = { names: bySetting.get(key) ?? [], value, source: { from: 'setting', key } };
    (execution.unapprovedSettings.includes(key) ? unapproved : values).push(row);
  }
  const known = isKnownKind(manifest);
  const { kind } = manifest;
  // Which repository a panel shows matters most.
  const repositoryFirst = (rows: SummaryValue[]) => {
    const isRepository = (row: SummaryValue) => row.names.includes('repo');
    return [...rows.filter(isRepository), ...rows.filter((row) => !isRepository(row))];
  };
  return {
    unapproved: repositoryFirst(unapproved),
    values: repositoryFirst(values.filter((row) => !isPageSize(row))),
    defaults,
    follows: manifest.reads.map((read) => followed(read, known)),
    kind: kind === null || known ? null : kind.id.replace('/', `@${kind.major}/`),
  };
}

/** One of the things approved together: a popup's tab by its name, and what it would run. */
export interface ApprovalPart {
  tab: string;
  execution: ExecutionManifest;
  manifest: ParsedManifest;
}

/** What several tabs would run, each thing once. What only some of them have names those. */
export function mergedSummary(parts: readonly ApprovalPart[]): Omit<ApprovalSummary, 'kind'> {
  const each = parts.map(({ execution, manifest }) => approvalSummary(execution, manifest));
  const tabsAt = (at: ReadonlySet<number>) => parts.filter((_part, index) => at.has(index)).map(({ tab }) => tab);
  function merged<T extends { tabs?: readonly string[] }>(
    rows: (summary: ApprovalSummary) => readonly T[], key: (row: T) => string,
    join: (same: readonly { row: T; index: number }[], at: ReadonlySet<number>) => T = ([first]) => first!.row,
  ): T[] {
    const found = new Map<string, { row: T; index: number }[]>();
    for (const [index, summary] of each.entries()) {
      for (const row of rows(summary)) {
        const same = found.get(key(row));
        if (same === undefined) found.set(key(row), [{ row, index }]);
        else same.push({ row, index });
      }
    }
    return [...found.values()].map((same) => {
      const at = new Set(same.map(({ index }) => index));
      const row = join(same, at);
      return at.size === each.length ? row : { ...row, tabs: tabsAt(at) };
    });
  }
  // A space setting is one thing, whatever each tab's parameter for it is called.
  const valueKey = ({ names, value, source }: SummaryValue) =>
    JSON.stringify([source, jsonText(value), ...(source.from === 'setting' ? [] : names)]);
  // But what it is for in one tab only is said of that tab.
  const allNames = (same: readonly { row: SummaryValue; index: number }[], at: ReadonlySet<number>): SummaryValue => {
    const names = [...new Set(same.flatMap(({ row }) => row.names))];
    const nameTabs = new Map(names.flatMap((name): [string, string[]][] => {
      const having = new Set(same.filter(({ row }) => row.names.includes(name)).map(({ index }) => index));
      return having.size === at.size ? [] : [[name, tabsAt(having)]];
    }));
    return { ...same[0]!.row, names, ...(nameTabs.size > 0 ? { nameTabs } : {}) };
  };
  const defaults = parts.flatMap(({ execution, manifest }) => manifest.params
    .filter(([name, value]) => statusOf(execution.params, name, value)?.from === 'default')
    .map(([name, value]) => JSON.stringify([name, jsonText(value)])));
  return {
    unapproved: merged((summary) => summary.unapproved, valueKey, allNames),
    values: merged((summary) => summary.values, valueKey, allNames),
    defaults: new Set(defaults).size,
    follows: merged((summary) => summary.follows, (follow) => JSON.stringify(follow)),
  };
}

/** The tabs' names as the sheet can tell them apart: numbered when two would be drawn alike in `max` characters. */
export function distinctNames(names: readonly string[], max: number): readonly string[] {
  if (new Set(names.map((name) => shownStart(name, max))).size === names.length) return names;
  return names.map((name, at) => {
    const start = shownStart(name, max - 20);
    return `${start}${start === name ? '' : '…'} (tab ${at + 1})`;
  });
}

/** Whether the tabs run one copy of one plugin in one space, so that they can be told of together. */
export function sameInstall(parts: readonly ApprovalPart[]): boolean {
  const install = ({ manifest: { plugin, space } }: ApprovalPart) =>
    JSON.stringify([plugin.name, plugin.release, plugin.hash, plugin.scope, space]);
  return new Set(parts.map(install)).size <= 1;
}

const wordsOf = (text: string): string[] =>
  text.toLowerCase().replace(/\bprs?\b/gu, 'pull request').split(/[^\p{L}\p{N}]+/u)
    .map((word) => word.replace(/s$/u, '')).filter((word) => word !== '');

/** Whether a panel's `title` plainly names its type: it is the type's own title, or holds all its words. */
export function titleNamesType(title: string, type: string, typeTitle: string | null): boolean {
  const [has, wanted] = [new Set(wordsOf(title)), wordsOf(type)];
  return title === typeTitle || (wanted.length > 0 && wanted.every((word) => has.has(word)));
}

/**
 * The last part of `path`, or as many as tell it from the host's other `spaces`. A folder that isn't
 * one of them keeps its whole path.
 */
export function folderName(path: string, spaces: readonly string[]): string {
  const parts = path.split('/').filter((part) => part !== '');
  if (parts.length === 0 || !spaces.includes(path)) return path;
  for (let count = 1; count < parts.length; count += 1) {
    const name = parts.slice(-count).join('/');
    if (!spaces.some((other) => other !== path && other.endsWith(`/${name}`))) return name;
  }
  return path;
}

/** One thing that differs between two manifests: Combine's words, or a value by its parameter's name or its setting. */
export type Difference = { words: string } | { name: string } | { setting: string; is: 'new' | 'gone' | 'changed' };

/** What `now` has that `before` hadn't, or the other way round, for the sheet's "Changed" line. */
export function differences(before: ParsedManifest, now: ParsedManifest): Difference[] {
  const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
  const text = (value: ExactValue | undefined) => (value === undefined ? undefined : jsonText(value));
  const changed = (a: readonly [string, ExactValue][], b: readonly [string, ExactValue][]): string[] => {
    const [was, is] = [new Map(a), new Map(b)];
    return [...new Set([...was.keys(), ...is.keys()])].filter((key) => text(was.get(key)) !== text(is.get(key)));
  };
  const out: Difference[] = [];
  if (before.space !== now.space) out.push({ words: 'the space' });
  if (before.panelType !== now.panelType) out.push({ words: 'the type of panel' });
  if (!same(before.plugin, now.plugin)) {
    const version = before.plugin.name !== now.plugin.name || before.plugin.release !== now.plugin.release;
    out.push({ words: version ? "the plugin's version" : before.plugin.hash !== now.plugin.hash
      ? "the plugin's files" : 'where the plugin is installed' });
  }
  if (!same([before.capabilities, before.mcp], [now.capabilities, now.mcp])) out.push({ words: 'what it may use' });
  out.push(...changed(before.params, now.params).map((name) => ({ name })));
  // Whether a value follows its setting isn't in the manifest, so each is named.
  const [had, has] = [new Map(before.settings), new Map(now.settings)];
  out.push(...changed(before.settings, now.settings).map((setting): Difference => (
    { setting, is: !had.has(setting) ? 'new' : !has.has(setting) ? 'gone' : 'changed' })));
  const reads = (manifest: ParsedManifest) => manifest.reads.map(({ key, reference }) => (
    reference === null ? [key] : [key, reference.kind, reference.value, jsonText(reference.schema)]));
  if (!same(reads(before), reads(now))) out.push({ words: 'what it follows' });
  const kind = ({ kind: of }: ParsedManifest) => (of === null ? null
    : [of.id, of.major, of.contract, jsonText(of.record), jsonText(of.selection), of.paging]);
  if (!same(kind(before), kind(now))) out.push({ words: 'the kind of panel it is' });
  if (before.page !== now.page) out.push({ words: 'what draws it' });
  if (!same(before.paging, now.paging)) out.push({ words: 'how it loads more' });
  return out;
}
