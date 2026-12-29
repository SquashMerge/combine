import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import {
  type PluginOp, isPluginFolder, parsePluginOutcome, pluginHostIsConnected, pluginHostTarget,
} from '../../src/model/pluginManagement';
import contract from '../fixtures/ipc-contract.json';
import { HOST_A, host, snapshot } from '../support/snapshots';

type Row = Record<string, unknown>;

const cases = contract.pluginManagementCases.map(({ op, result }) => ({ op: op as PluginOp, result: result as Row }));

/** Every value of `key` anywhere in the samples. */
function seen(value: unknown, key: string, found = new Set<unknown>()): Set<unknown> {
  if (typeof value !== 'object' || value === null) return found;
  for (const [name, child] of Object.entries(value)) {
    if (name === key) found.add(typeof child === 'object' && child !== null ? (child as Row)['type'] : child);
    seen(child, key, found);
  }
  return found;
}

/** A copy of the first sample of a result type, with `change` applied to it. */
function altered(type: string, change: (result: any, op: any) => void, reviewType?: string) {
  const found = structuredClone(cases.find(({ result }) => result['type'] === type
    && (reviewType === undefined || (result['review'] as Row)['type'] === reviewType))!);
  change(found.result, found.op);
  return () => parsePluginOutcome(found.result, found.op);
}

describe('parsePluginOutcome', () => {
  it('reads every variant of the shared samples unchanged', () => {
    for (const { op, result } of cases) expect(parsePluginOutcome(result, op)).toEqual(result);
  });

  it('has a sample of every variant', () => {
    const all = cases.map(({ result }) => result);
    const has = (key: string, values: unknown[]) => expect([...seen(all, key)]).toEqual(expect.arrayContaining(values));
    expect(new Set(all.map((result) => result['type']))).toEqual(
      new Set(['listed', 'review', 'done', 'partial', 'panels_approved', 'unknown', 'refused']),
    );
    expect(new Set(cases.map(({ op }) => (op.type === 'preview' ? op.of.type : op.type)))).toEqual(
      new Set(['list', 'confirm', 'approve_panels', 'starter', 'folder', 'sources', 'uninstall']),
    );
    has('review', ['install', 'sources', 'uninstall']);
    has('action', ['install', 'update', 'replace', 'repair', 'up_to_date']);
    has('project', ['not_project', 'present', 'missing', 'unknown']);
    has('copy', ['good', 'differs', 'unusable']);
    has('fix', ['repair', 'update', 'reinstall']);
    has('change', ['same', 'added', 'changed', 'removed']);
    has('added', [true, false]);
    expect(new Set([...seen(all, 'kept_sources')])).toEqual(new Set(['known', 'copy_unusable', 'settings_unusable']));
    has('reason', ['changed', 'gone', 'not_ready']);
    has('kind', ['cli', 'mcp']);
    has('state', ['approved', 'approve', 'approve_changed', 'add_tools', 'add', 'replace', 'missing']);
    has('code', ['changed', 'expired', 'busy', 'too_large', 'unavailable', 'update_combine', 'refused']);
    const notes = all.flatMap((result) => ((result['review'] as Row | undefined)?.['notes'] ?? []) as Row[]);
    expect(new Set(notes.map((note) => note['type']))).toEqual(new Set(['draws_panels', 'new_major', 'pins_may_break', 'kinds_changed']));
  });

  it('refuses a result that does not answer the operation', () => {
    const list: PluginOp = { type: 'list' };
    const confirm: PluginOp = { type: 'confirm', offer: '1' as DecimalU64 };
    const preview: PluginOp = { type: 'preview', of: { type: 'folder', folder: '/x' } };
    const listed = cases.find(({ result }) => result['type'] === 'listed')!.result;
    expect(() => parsePluginOutcome(listed, confirm)).toThrow();
    for (const type of ['done', 'partial', 'unknown']) {
      const result = cases.find((found) => found.result['type'] === type)!.result;
      for (const op of [list, preview]) expect(() => parsePluginOutcome(result, op)).toThrow();
    }
    expect(altered('review', (_result, op) => { op.type = 'list'; })).toThrow();
    for (const reviewType of ['install', 'sources', 'uninstall']) {
      const of = reviewType === 'install' ? 'starter' : reviewType;
      const sample = () => cases.find((found) => found.op.type === 'preview' && found.op.of.type === of)!;
      const { op, result } = structuredClone(sample());
      if (op.type !== 'preview' || op.of.type === 'folder') throw new Error('a targeted preview');
      for (const target of [
        { ...op.of.target, name: 'other' },
        { name: op.of.target.name, scope: { type: 'project' as const, path: '/elsewhere' } },
      ]) {
        expect(() => parsePluginOutcome(result, { type: 'preview', of: { type: op.of.type as 'starter', target } }))
          .toThrow('review for this operation');
      }
    }
    expect(altered('review', (result) => { result.review.type = 'sources'; }, 'uninstall')).toThrow();
  });

  it.each<[string, () => unknown]>([
    ['an unknown type', altered('listed', (r) => { r.type = 'installed'; })],
    ['a missing list', altered('listed', (r) => { delete r.starters; })],
    ['a flag as text', altered('listed', (r) => { r.settings_unusable = 'true'; })],
    ['a repeated plugin', altered('listed', (r) => { r.installed.push(r.installed[0]); })],
    ['a repeated starter', altered('listed', (r) => { r.starters.push(r.starters[0]); })],
    ['an unknown project state', altered('listed', (r) => { r.installed[0].project = 'gone'; })],
    ['an unknown copy fix', altered('listed', (r) => { r.installed[2].copy.fix = 'folder'; })],
    ['fewer approvals than names', altered('listed', (r) => { r.installed[0].needs_approval_count = 1; })],
    ['a plugin without its hash', altered('listed', (r) => { delete r.installed[0].plugin_hash; })],
    ['absent updated panels', altered('listed', (r) => { delete r.installed[0].updated_panels; })],
    ['an updated panel without its hash', altered('review', (r) => { delete r.updated_panels.panels[0].manifest_hash; })],
    ['an updated panel without its approval', altered('review', (r) => { delete r.updated_panels.panels[0].approved_hash; })],
    ['a repeated updated panel', altered('review', (r) => { r.updated_panels.panels.push(r.updated_panels.panels[0]); })],
    ['updated panels without their count', altered('review', (r) => { delete r.updated_panels.more; })],
    ['updated panels that say nothing of pages', altered('review', (r) => { delete r.updated_panels.pages; })],
    ['a panel left that was not asked for', altered('panels_approved', (_r, op) => { op.panels.pop(); op.panels.pop(); })],
    ['an unknown reason', altered('panels_approved', (r) => { r.not_approved[0].reason = 'busy'; })],
    ['a panel approval for a confirm', altered('panels_approved', (_r, op) => { op.type = 'confirm'; })],
    ['an absent missing program list', altered('listed', (r) => { delete r.installed[0].missing_programs; })],
    ['a repeated missing program', altered('listed', (r) => { r.installed[0].missing_programs[1].name = 'acli'; })],
    ['a missing program without its sign-in', altered('listed', (r) => { delete r.installed[0].missing_programs[0].sign_in; })],
    ['a missing program without where it is', altered('listed', (r) => { delete r.installed[0].missing_programs[0].found; })],
    ['an absent count of sources to set up', altered('listed', (r) => { delete r.installed[0].not_set_up; })],
    ['a numeric offer', altered('review', (r) => { r.offer = 7; })],
    ['an absent offer', altered('review', (r) => { delete r.offer; })],
    ['an unknown action', altered('review', (r) => { r.review.action = { type: 'downgrade' }; })],
    ['an unknown source state', altered('review', (r) => { r.review.sources[0].state = 'granted'; })],
    ['an absent command', altered('review', (r) => { delete r.review.sources[0].command; })],
    ['a repeated source', altered('review', (r) => { r.review.sources.push(r.review.sources[0]); })],
    ['a source without added', altered('review', (r) => { delete r.review.sources[0].added; })],
    ['added as text', altered('review', (r) => { r.review.sources[0].added = 'false'; })],
    ['a tool without added', altered('review', (r) => { delete r.review.sources[6].tools[0].added; })],
    ['absent removed sources', altered('review', (r) => { delete r.review.removed_sources; })],
    ['a removed source of an unknown kind', altered('review', (r) => { r.review.removed_sources[0].kind = 'http'; })],
    ['a removed source without its label', altered('review', (r) => { delete r.review.removed_sources[0].label; })],
    ['a removed source without tools', altered('review', (r) => { delete r.review.removed_sources[0].tools; })],
    ['a repeated removed source', altered('review', (r) => { r.review.removed_sources.push(r.review.removed_sources[0]); })],
    ['absent refreshes', altered('review', (r) => { delete r.review.refreshes; }, 'uninstall')],
    ['a refreshing plugin that is no name', altered('review', (r) => { r.review.refreshes = [1]; }, 'uninstall')],
    ['a repeated file', altered('review', (r) => { r.review.files.push(r.review.files[0]); })],
    ['a note without its version', altered('review', (r) => { delete r.review.notes[1].to; })],
    ['an absent release', altered('done', (r) => { delete r.release; })],
    ['an unknown code', altered('refused', (r) => { r.code = 'nope'; })],
    ['a message with another code', altered('refused', (r) => { r.code = 'busy'; })],
  ])('refuses %s', (_name, parse) => {
    expect(parse).toThrow();
  });
});

describe('plugin hosts and folders', () => {
  const live = host('mini', HOST_A, { kind: 'connected' }, [], { id: 'fake', instance: null });

  it('targets any live host and follows its connection', () => {
    const target = pluginHostTarget(live)!;
    expect(target).toEqual({ hostId: HOST_A, expected: { connectionNumber: live.connectionNumber, instance: null } });
    expect(pluginHostTarget({ ...live, spacesLive: false })).toBeNull();
    expect(pluginHostTarget({ ...live, backend: null })).toBeNull();
    expect(pluginHostTarget(undefined)).toBeNull();
    expect(pluginHostIsConnected(snapshot([live]), target)).toBe(true);
    expect(pluginHostIsConnected(snapshot([{ ...live, connectionNumber: '9' as DecimalU64 }]), target)).toBe(false);
    expect(pluginHostIsConnected(null, target)).toBe(false);
  });

  it('takes an absolute folder of at most 4,096 bytes', () => {
    expect(isPluginFolder(`/${'a'.repeat(4095)}`)).toBe(true);
    expect(isPluginFolder(`/${'a'.repeat(4096)}`)).toBe(false);
    expect(isPluginFolder(`/${'é'.repeat(2048)}`)).toBe(false);
    for (const folder of ['', 'plugins/acme', '/a\0b']) expect(isPluginFolder(folder)).toBe(false);
  });
});
