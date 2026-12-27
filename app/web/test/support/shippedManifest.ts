import github from '../../../../plugins/github/plugin.json';
import jira from '../../../../plugins/jira/plugin.json';
import linear from '../../../../plugins/linear/plugin.json';
import branchReview from '../../../../crates/combined/src/core/kinds/branch-review.json';
import checks from '../../../../crates/combined/src/core/kinds/checks.json';
import diff from '../../../../crates/combined/src/core/kinds/diff.json';
import issueDetail from '../../../../crates/combined/src/core/kinds/issue-detail.json';
import issueList from '../../../../crates/combined/src/core/kinds/issue-list.json';
import prDetail from '../../../../crates/combined/src/core/kinds/pr-detail.json';
import prList from '../../../../crates/combined/src/core/kinds/pr-list.json';
import type { ExecutionManifest, ManifestParam, ScalarValue } from '../../src/model/panels';

type Selection = { sets?: string; reads?: string; value?: string; schema?: object };
interface KindFile { record: unknown; selection?: Selection; paging?: { mode: string; key: string } }
interface TypeFile {
  title: string;
  kind?: string;
  reads?: string[];
  params?: { properties: Record<string, { default?: ScalarValue; 'x-combine-setting'?: string }> };
}
interface PluginFile {
  name: string;
  release: string;
  capabilities: { cli?: string[]; mcp?: string[] };
  panels: Record<string, TypeFile>;
}

const KINDS = {
  'branch-review': branchReview, checks, diff, 'issue-detail': issueDetail, 'issue-list': issueList, 'pr-detail': prDetail, 'pr-list': prList,
} as unknown as Record<string, KindFile>;
export const SHIPPED = { github, jira, linear } as unknown as Record<'github' | 'jira' | 'linear', PluginFile>;

const kindFile = (reference: string): KindFile => {
  const kind = KINDS[reference.replace('combine@1/', '')];
  if (kind === undefined) throw new Error(`no built-in kind ${reference}`);
  return kind;
};

interface Given {
  /** What `panel.json` sets. */
  params?: Record<string, ScalarValue>;
  /** The space's settings; only the ones a parameter reads get into the manifest. */
  settings?: Record<string, ScalarValue>;
  unapproved?: string[];
  also?: string[];
  scope?: 'host' | 'project';
  space?: string;
  panel?: string;
}

/**
 * What the daemon would send for a panel of a shipped plugin, from the plugin's own `plugin.json` and
 * the built-in kinds' files. The hashes are stand-ins.
 */
export function shippedManifest(plugin: keyof typeof SHIPPED, type: string, given: Given = {}): ExecutionManifest {
  const file = SHIPPED[plugin];
  const panel = file.panels[type];
  if (panel === undefined) throw new Error(`no panel type ${type}`);
  const space = given.space ?? '/work/app';
  const params: ManifestParam[] = [];
  const settings: Record<string, ScalarValue> = {};
  for (const [name, property] of Object.entries(panel.params?.properties ?? {})) {
    const key = property['x-combine-setting'];
    const own = given.params?.[name];
    const setting = key === undefined ? undefined : given.settings?.[key];
    if (own !== undefined) params.push({ name, value: own, from: 'panel', setting: null });
    else if (key !== undefined && setting !== undefined) {
      settings[key] = setting;
      params.push({ name, value: setting, from: 'setting', setting: key });
    } else if (property.default !== undefined) params.push({ name, value: property.default, from: 'default', setting: null });
  }
  const kind = panel.kind === undefined ? null : kindFile(panel.kind);
  const reads = panel.reads?.map((reference) => {
    const { selection } = kindFile(reference);
    return { key: selection!.sets, kind: reference, schema: selection!.schema, value: selection!.value };
  }) ?? (kind?.selection?.reads === undefined ? [] : [{ key: kind.selection.reads, kind: null, schema: null, value: null }]);
  return {
    space, panel: given.panel ?? type, manifestHash: '1f'.repeat(32), approved: false,
    manifest: JSON.stringify({
      capabilities: { cli: [...file.capabilities.cli ?? []].sort(), mcp: [...file.capabilities.mcp ?? []].sort() },
      kind: kind === null ? null : {
        contract: '2e'.repeat(32), id: panel.kind!.replace('@1', ''), major: 1, paging: kind.paging ?? null, record: kind.record,
        selection: kind.selection ?? null,
      },
      paging: null,
      panel_type: type,
      params: Object.fromEntries(params.map(({ name, value }) => [name, value])),
      plugin: { hash: '3d'.repeat(32), name: file.name, release: file.release, scope: given.scope ?? 'host' },
      reads, settings, space, version: 2,
    }),
    params, unapprovedSettings: given.unapproved ?? [], also: given.also ?? [],
    everySpace: (given.panel ?? type).startsWith('@detail/') && (given.scope ?? 'host') === 'host'
      && !Object.values(panel.params?.properties ?? {}).some((property) => property['x-combine-setting'] !== undefined),
  };
}
