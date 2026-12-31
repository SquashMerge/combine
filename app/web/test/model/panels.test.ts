import { describe, expect, it } from 'vitest';
import contract from '../fixtures/ipc-contract.json';
import refreshFixture from '../fixtures/refresh-event.json';
import type { DecimalU64 } from '../../src/model/ids';
import {
  type PanelList,
  type PanelSummary,
  PANELS_LOADING,
  closedPanelLabel,
  isLoadingList,
  panelEntry,
  parsePanelRefreshReply,
  parsePanelsChanged,
  tabLabel,
} from '../../src/model/panels';
import { changesAnnouncement, changesSummary } from '../support/localChanges';
import { loadPanelsEventFixture } from '../support/memoryPanelPort';

const fixture = loadPanelsEventFixture();

describe('parsePanelRefreshReply', () => {
  it.each(Object.values(refreshFixture))('preserves the native token, scope and lossless request ID ($kind)', (reply) => {
    expect(parsePanelRefreshReply(reply)).toEqual(reply);
  });

  it.each([
    { token: 'AB'.repeat(16) }, { token: 'a'.repeat(31) }, { token: undefined },
    { nativeSession: 2 }, { request: '09007199254740993' }, { request: '18446744073709551616' },
    { space: undefined }, { panel: null }, { outcome: 'published' },
  ])('rejects malformed native reply fields: %j', (bad) => {
    expect(() => parsePanelRefreshReply({ ...refreshFixture.panelRefreshRequestedAdmitted, ...bad })).toThrow();
  });

  it('leaves generic errors and paging replies to their existing parser', () => {
    expect(parsePanelRefreshReply(fixture.error)).toBeNull();
    expect(parsePanelRefreshReply({ kind: 'page_requested' })).toBeNull();
    expect(() => parsePanelRefreshReply({ ...refreshFixture.panelRefreshError, code: undefined })).toThrow();
  });
});

function summary(overrides: Partial<PanelSummary> = {}): PanelSummary {
  return {
    id: 'notes',
    title: null,
    renderer: 'markdown',
    revision: '1' as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: null,
    lifetime: 'persistent',
    ...overrides,
  };
}

function list(panels: PanelSummary[], skipped: PanelList['skipped'] = []): PanelList {
  return { space: '/work', panels, closedPanels: [], skipped, error: null };
}

describe('parsePanelsChanged', () => {
  it('reads the project file a panel shows, and why its text may be old', () => {
    const { list, ...event } = fixture.plugins as { list: object };
    const parse = (panels: unknown[]) => {
      const parsed = parsePanelsChanged({ ...event, list: { ...list, panels } });
      return parsed.kind === 'list' ? parsed.list.panels : [];
    };
    expect(parse(contract.filePanels)).toEqual(contract.filePanels);
    const { file, ...plain } = contract.filePanels[0]!;
    expect(file).toEqual({ path: 'docs/plan.md' });
    expect(parse([plain])[0]).not.toHaveProperty('file');
    for (const bad of [null, 'docs/plan.md', {}, { path: 7 }, { path: 'a.md', problem: null }]) {
      expect(() => parse([{ ...plain, file: bad }])).toThrow('file');
    }
  });

  it("reads a panel's page, and that a plugin draws it", () => {
    const { list, ...event } = fixture.plugins as { list: object };
    const parse = (panels: unknown[]) => {
      const parsed = parsePanelsChanged({ ...event, list: { ...list, panels } });
      return parsed.kind === 'list' ? parsed.list.panels : [];
    };
    expect(parse(contract.webPanels)).toEqual(contract.webPanels);
    const entry = contract.webPanels[2]!;
    for (const bad of [null, 'list', {}, { withoutPages: 7 }]) {
      expect(() => parse([{ ...entry, page: { ...entry.page, plugin: bad } }])).toThrow('plugin');
    }
  });

  it('parses_a_plugin_panel_and_its_announcement', () => {
    const pushed = parsePanelsChanged(fixture.plugins);
    if (pushed.kind !== 'list') throw new Error('a list');
    const [prs, fresh, retained, empty] = pushed.list.panels;
    expect(prs?.renderer).toBe('records');
    expect(prs?.plugin).toEqual({
      reference: 'gh@1/prs',
      kind: null,
      refresh: { policy: 'interval', intervalSecs: 60 },
      manifestHash: 'cd'.repeat(32),
      selectionEmpty: false,
      announcement: {
        resultId: '9007199254740993',
        generation: '4',
        targetGeneration: '4',
        descriptorHash: 'ab'.repeat(32),
        recordType: 'combine/row@1',
        bytes: 2048,
        records: 12,
        errors: 1,
        recordsCapped: false,
        asOfMs: 1767225600000,
        finishedMs: 1767225601500,
        mark: 'current',
        freshPublication: true,
      },
    });
    expect(fresh?.plugin).toEqual({
      reference: 'gh@1/issues',
      kind: { id: 'gh/issues', hash: 'ef'.repeat(32) },
      refresh: null,
      manifestHash: null,
      announcement: null,
      selectionEmpty: false,
      sourceApproval: { name: 'gh', scope: { type: 'project', path: '/work' } },
      topics: 'agent.status agent/*',
    });
    expect(retained?.plugin).toMatchObject({
      selectionEmpty: false,
      announcement: {
        resultId: '9007199254740993',
        generation: '4',
        targetGeneration: '18446744073709551615',
        mark: 'stale',
        freshPublication: false,
      },
    });
    expect(empty?.plugin).toMatchObject({ selectionEmpty: true, announcement: null });
  });

  function pluginEvent() {
    const list = fixture.plugins['list'] as { panels: { plugin: { announcement: Record<string, unknown> } }[] };
    const [entry] = list.panels;
    if (entry === undefined) throw new Error('a plugin entry');
    return {
      plugin: entry.plugin,
      withPlugin: (plugin: object) => ({
        ...fixture.plugins,
        list: { ...list, panels: [{ ...entry, plugin }] },
      }),
    };
  }

  it('fills absent booleans and leaves an independent failed result without a target', () => {
    const { plugin, withPlugin } = pluginEvent();
    const { targetGeneration: _target, freshPublication: _fresh, ...announcement } = plugin.announcement;
    const parsed = parsePanelsChanged(withPlugin({ ...plugin, announcement: { ...announcement, mark: 'failed' } }));
    if (parsed.kind !== 'list') throw new Error('a list');
    const independent = parsed.list.panels[0]?.plugin;
    expect(independent).toMatchObject({
      selectionEmpty: false,
      announcement: { mark: 'failed', freshPublication: false },
    });
    expect(independent?.announcement).not.toHaveProperty('targetGeneration');
  });

  it('reads the later pages of an announcement, absent as none', () => {
    const { plugin, withPlugin } = pluginEvent();
    const parse = (patch: Record<string, unknown>) => {
      const list = parsePanelsChanged(withPlugin({ ...plugin, announcement: { ...plugin.announcement, ...patch } }));
      if (list.kind !== 'list') throw new Error('a list');
      return list.list.panels[0]?.plugin?.announcement;
    };
    expect(parse({})).not.toHaveProperty('laterPages');
    expect(parse({ laterPages: ['9007199254740993', '2'] })?.laterPages).toEqual(['9007199254740993', '2']);
    const most = Array.from({ length: 64 }, (_, i) => String(i + 1));
    expect(parse({ laterPages: most })?.laterPages).toHaveLength(64);
    for (const laterPages of [[], [...most, '65'], [1], ['x'], 'n', null]) {
      expect(() => parse({ laterPages })).toThrow();
    }
  });

  it('reads what an announcement is of, absent when it follows nothing', () => {
    const { plugin, withPlugin } = pluginEvent();
    const parse = (patch: Record<string, unknown>) => {
      const list = parsePanelsChanged(withPlugin({ ...plugin, announcement: { ...plugin.announcement, ...patch } }));
      if (list.kind !== 'list') throw new Error('a list');
      return list.list.panels[0]?.plugin?.announcement;
    };
    const subject = { id: '0123456789abcdef', label: 'acme/widgets#12' };
    expect(parse({})).not.toHaveProperty('subject');
    expect(parse({ subject })?.subject).toEqual(subject);
    for (const bad of [null, 'x', { id: 'a' }, { id: 1, label: '' }]) expect(() => parse({ subject: bad })).toThrow('subject');
  });

  it('reads what a local changes result compares, absent on any other', () => {
    const { plugin, withPlugin } = pluginEvent();
    const changes = {
      base: 'origin/main', commit: '1a2b3c4d', branch: 'topic', doing: 'merge', conflicts: 2, newFilesLeftOut: 204, prefix: 'app/',
    };
    const parse = (value: unknown) => {
      const announcement = { ...plugin.announcement, ...(value === undefined ? {} : { changes: value }) };
      const list = parsePanelsChanged(withPlugin({ ...plugin, announcement }));
      if (list.kind !== 'list') throw new Error('a list');
      return list.list.panels[0]?.plugin?.announcement;
    };
    expect(parse(undefined)).not.toHaveProperty('changes');
    expect(parse(changes)?.changes).toEqual(changes);
    const first = { ...changes, commit: null, branch: null, doing: null };
    expect(parse(first)?.changes).toEqual(first);
    for (const doing of ['rebase', 'cherry_pick', 'revert']) expect(parse({ ...changes, doing })?.changes?.doing).toBe(doing);
    for (const bad of [null, 'x', { ...changes, doing: 'bisect' }, { ...changes, conflicts: -1 }, { ...changes, base: null }]) {
      expect(() => parse(bad)).toThrow();
    }
  });

  it('rejects malformed selection and publication metadata', () => {
    const { plugin, withPlugin } = pluginEvent();
    const withAnnouncement = (patch: Record<string, unknown>) =>
      withPlugin({ ...plugin, announcement: { ...plugin.announcement, ...patch } });
    for (const targetGeneration of [4, null, '18446744073709551616']) {
      expect(() => parsePanelsChanged(withAnnouncement({ targetGeneration }))).toThrow('decimal u64');
    }
    expect(() => parsePanelsChanged(withAnnouncement({ freshPublication: 'true' }))).toThrow('freshPublication');
    expect(() => parsePanelsChanged(withAnnouncement({ mark: 'unknown' }))).toThrow('mark');
    expect(() => parsePanelsChanged(withPlugin({ ...plugin, selectionEmpty: 'true' }))).toThrow('selectionEmpty');
    expect(() => parsePanelsChanged(withPlugin({ ...plugin, selectionEmpty: true }))).toThrow('announcement must be null');
  });

  it('keeps the plugin whose source review a failed panel links to', () => {
    const { plugin, withPlugin } = pluginEvent();
    const parsed = (sourceApproval: unknown) => {
      const event = parsePanelsChanged(withPlugin({ ...plugin, sourceApproval }));
      if (event.kind !== 'list') throw new Error('a list');
      return event.list.panels[0]!.plugin;
    };
    const listed = parsePanelsChanged(fixture.plugins);
    if (listed.kind !== 'list') throw new Error('a list');
    expect(listed.list.panels[0]!.plugin).not.toHaveProperty('sourceApproval');
    expect(parsed({ name: 'gh', scope: { type: 'host' } })?.sourceApproval).toEqual({
      name: 'gh', scope: { type: 'host' },
    });
    for (const bad of [null, 'gh', {}, { name: 'gh' }, { name: 1, scope: { type: 'host' } },
      { name: 'gh', scope: { type: 'user' } }, { name: 'gh', scope: { type: 'project' } }]) {
      expect(() => parsed(bad)).toThrow();
    }
  });

  it('parses_a_pulled_result_a_manifest_and_an_approval', () => {
    const result = parsePanelsChanged(fixture.result);
    if (result.kind !== 'result') throw new Error('a result');
    expect(result).toMatchObject({ request: '14', result: { panel: 'prs', resultId: '9007199254740993' } });
    expect(result.result.descriptor).toMatchObject({ recordType: 'combine/row@1', xAxis: null });
    expect(result.result.descriptor.columns?.map((column) => column.id)).toEqual(['title', 'state']);
    expect(result.result.result.records).toEqual([{ title: 'Fix it', state: 'open' }]);
    expect(result.result).toMatchObject({ appended: '12', linesDropped: '3', kindHash: null });
    expect(parsePanelsChanged(fixture.manifest)).toEqual({
      kind: 'manifest',
      hostId: 'host-1',
      request: '15',
      manifest: {
        space: '/work',
        panel: 'prs',
        manifestHash: 'cd'.repeat(32),
        approved: false,
        manifest: '{"version":1}',
        params: [{ name: 'state', value: 'open', from: 'setting', setting: 'gh.state' }],
        unapprovedSettings: ['gh.state'],
        also: ['issues'],
        everySpace: false,
      },
    });
    const { everySpace: _, ...older } = (fixture.manifest as { manifest: Record<string, unknown> }).manifest;
    expect(() => parsePanelsChanged({ ...(fixture.manifest as object), manifest: older })).toThrow('everySpace');
    expect(parsePanelsChanged(fixture.approved)).toEqual({
      kind: 'approved',
      hostId: 'host-1',
      request: '16',
      space: '/work',
      panel: 'prs',
      manifestHash: 'cd'.repeat(32),
    });
  });

  it('requires explicit nullable kind fields in plugin entries and pull results', () => {
    const list = fixture.plugins['list'] as { panels: { plugin: Record<string, unknown> }[] };
    const [entry] = list.panels;
    if (entry === undefined) throw new Error('a plugin entry');
    const { kind: _kind, ...withoutKind } = entry.plugin;
    const withPlugin = (plugin: object) => ({
      ...fixture.plugins,
      list: { ...list, panels: [{ ...entry, plugin }] },
    });
    expect(() => parsePanelsChanged(withPlugin(withoutKind))).toThrow('plugin.kind');
    for (const kind of [[], 1, {}, { id: 1 }, { id: 'gh/issues', hash: 'EF'.repeat(32) }]) {
      expect(() => parsePanelsChanged(withPlugin({ ...withoutKind, kind }))).toThrow('plugin.kind');
    }
    const { kindHash: _hash, ...withoutHash } = fixture.result['result'] as Record<string, unknown>;
    expect(() => parsePanelsChanged({ ...fixture.result, result: withoutHash })).toThrow('result.kindHash');
    for (const kindHash of [[], 1, 'ab', 'AB'.repeat(32), `${'a'.repeat(64)}\n`]) {
      expect(() => parsePanelsChanged({
        ...fixture.result,
        result: { ...withoutHash, kindHash },
      })).toThrow('result.kindHash');
    }
    expect(parsePanelsChanged(fixture.kindResult)).toMatchObject({
      kind: 'result',
      hostId: 'host-1',
      request: '20',
      result: {
        panel: 'fresh',
        resultId: '9007199254740994',
        kindHash: 'ef'.repeat(32),
        descriptor: { recordType: 'combine/log@1' },
        result: { records: [{ at: '2026-01-01T00:00:00Z', text: 'Issue opened' }] },
        appended: '0',
        linesDropped: '0',
      },
    });
  });

  it('checks a kind reply envelope and leaves the payload unchecked', () => {
    expect(parsePanelsChanged(fixture.kind)).toEqual({
      kind: 'kind',
      nativeSession: '1',
      hostId: 'host-1',
      request: '1',
      hash: 'ef'.repeat(32),
      definitionJson: '{"version":1, "title":"Issues", "record":"combine/log@1", "view":{}}',
    });
    expect(parsePanelsChanged(fixture.kindError)).toEqual({
      kind: 'error',
      hostId: 'host-1',
      request: '21',
      code: 'invalid_request',
      message: 'the kind definition is not available',
    });
    expect(() => parsePanelsChanged({ ...fixture.kind, hostId: 1 })).toThrow('hostId');
    expect(() => parsePanelsChanged({ ...fixture.kind, request: 1 })).toThrow('decimal u64');
    expect(parsePanelsChanged({ ...fixture.kind, hash: 1, definitionJson: '[' })).toMatchObject({
      hash: 1,
      definitionJson: '[',
    });
  });

  it('parses_an_append_and_refuses_records_that_are_not_objects', () => {
    expect(parsePanelsChanged(fixture.append)).toEqual({
      kind: 'append',
      nativeSession: '1',
      hostId: 'host-1',
      space: '/work',
      panel: 'log',
      resultId: '9007199254740993',
      fromSeq: '9007199254740995',
      records: [{ text: 'first' }, { text: 'second' }],
      linesDropped: '2',
    });
    for (const records of [{}, [{ text: 'a' }, 'b'], [null], [[1]]]) {
      expect(() => parsePanelsChanged({ ...fixture.append, records })).toThrow('panels event.records');
    }
    expect(() => parsePanelsChanged({ ...fixture.result, result: { ...(fixture.result['result'] as object), appended: 3 } })).toThrow();
  });

  it('fills_the_data_fields_of_a_panel_that_has_none_and_refuses_a_bad_result', () => {
    const bare = { ...(fixture.panel['panel'] as object) } as Record<string, unknown>;
    delete bare['descriptor'];
    delete bare['result'];
    const parsed = parsePanelsChanged({ ...fixture.panel, panel: bare });
    if (parsed.kind !== 'panel') throw new Error('a panel');
    expect(parsed.panel.descriptor).toBeNull();
    expect(parsed.panel.result).toBeNull();
    expect(() => parsePanelsChanged({ ...fixture.panel, panel: { ...bare, descriptor: 3 } })).toThrow(
      'panel content.descriptor',
    );
    expect(() => parsePanelsChanged({ ...fixture.panel, panel: { ...bare, result: 'x' } })).toThrow(
      'panel content.result',
    );
  });

  it('parses_a_file_at_the_base', () => {
    const at = { kind: 'file_base', hostId: 'host-1', request: '21', path: 'docs/plan.md', base: 'origin/main', commit: '9c'.repeat(20) };
    const blob = '1f'.repeat(20);
    expect(parsePanelsChanged(fixture.fileBase)).toEqual({ ...at, result: { type: 'text', blob, part: '# Plan\n', next: 7 } });
    const parse = (result: object) => parsePanelsChanged({ ...fixture.fileBase, result });
    expect(parse({ type: 'text', blob, part: '' })).toEqual({ ...at, result: { type: 'text', blob, part: '', next: null } });
    expect(parse({ type: 'same' })).toEqual({ ...at, result: { type: 'same' } });
    expect(parse({ type: 'absent' })).toEqual({ ...at, result: { type: 'absent' } });
    expect(parsePanelsChanged(fixture.fileBaseProblem)).toMatchObject({
      base: null,
      commit: null,
      result: { type: 'problem', code: 'changes_failed', message: "This folder isn't in a git repository." },
    });
    expect(() => parse({ type: 'gone' })).toThrow('panels event.result.type');
    expect(() => parse({ type: 'text', blob, part: 'a', next: 0 })).toThrow('panels event.result.next');
    expect(() => parse({ type: 'problem', code: 'x' })).toThrow('panels event.result.message');
    expect(() => parsePanelsChanged({ ...fixture.fileBase, commit: 3 })).toThrow('panels event.commit');
  });

  it('parses what a stream sends for a chart and a table', () => {
    const where = { hostId: 'host-1', nativeSession: '1', space: '/work' };
    expect(parsePanelsChanged(fixture.chartAppend)).toMatchObject({ kept: '1', updatedMs: 1_798_621_201_123 });
    expect(parsePanelsChanged(fixture.replace)).toEqual({
      kind: 'replace', ...where, panel: 'procs', resultId: '9007199254740993', seq: '9007199254740995',
      records: [{ key: 'a', cells: { cpu: 1.5 } }], updatedMs: 1_798_621_200_123,
    });
    expect(parsePanelsChanged(fixture.streamState)).toEqual({
      kind: 'stream_state', ...where, panel: 'cpu', resultId: '8', live: false, linesDropped: '3', pointsSkipped: '12',
    });
    expect(parsePanelsChanged(fixture.chartResult)).toMatchObject({
      result: {
        appended: '42', linesDropped: '2', descriptor: { yAxis: { min: 0, max: 100 } },
        stream: { live: true, pointsSkipped: '12', updatedMs: 1_798_621_200_123 },
      },
    });
  });

  it('parses_every_kind_of_the_shared_fixture', () => {
    expect(Object.keys(fixture)).toEqual([
      'selectionApplied',
      'selectionIgnored',
      'selectionRefused',
      'selectionUnavailable',
      'selectionCleared',
      'changesReviews',
      'list',
      'push',
      'plugins',
      'loading',
      'panel',
      'result',
      'kindResult',
      'kind',
      'kindError',
      'manifest',
      'approved',
      'error',
      'closed',
      'pinned',
      'reopened',
      'created',
      'files',
      'fileBase',
      'fileBaseProblem',
      'snippet',
      'worktrees',
      'worktreeCount',
      'worktreeChosen',
      'snippetReview',
      'settingSaved',
      'spacePlugins',
      'disconnected',
      'append',
      'chartResult',
      'chartAppend',
      'replace',
      'streamState',
    ]);
    expect(parsePanelsChanged(fixture.snippet)).toEqual({
      kind: 'snippet', hostId: 'host-1', request: '23', result: { type: 'lines', first: 2, last: 3, from: 'project', lines: ['two', 'three'] },
    });
    const snippet = (result: object) => parsePanelsChanged({ ...fixture.snippet, result });
    expect(snippet({ type: 'problem', code: 'c', message: 'm' })).toMatchObject({ result: { message: 'm' } });
    expect(parsePanelsChanged(fixture.snippetReview)).toMatchObject({
      result: { code: 'not_approved', target: { name: 'github', scope: { type: 'host' } } },
    });
    expect(() => snippet({ type: 'problem', code: 'c', message: 'm', target: {} })).toThrow();
    expect(() => snippet({ type: 'lines', first: 1, last: 1, lines: [] })).toThrow('panels event.result.from');
    expect(() => snippet({ type: 'lines', first: 0, last: 1, from: 'github', lines: [] })).toThrow('panels event.result.first');
    expect(() => snippet({ type: 'gone' })).toThrow('panels event.result.type');
    const listed = parsePanelsChanged(fixture.list);
    expect(listed).toMatchObject({ kind: 'list', hostId: 'host-1', request: '7' });
    if (listed.kind !== 'list') throw new Error('a list');
    const [classes, notes] = listed.list.panels;
    expect(classes).toEqual({
      id: 'classes',
      title: 'Class diagram',
      renderer: 'mermaid',
      revision: '9007199254740993',
      state: 'failed',
      error: { code: 'syntax', message: 'unexpected token', line: 2, column: 11, snippet: '  A -> B' },
      createdBy: { type: 'agent', slot: 'claude' },
      lifetime: 'persistent',
      plugin: null,
    });
    expect(notes).toMatchObject({ title: null, state: 'validated', error: null, createdBy: { type: 'user' } });
    expect(listed.list.skipped).toEqual([{ panel: 'broken', reason: "panel.json can't be used" }]);
    expect(parsePanelsChanged(fixture.push)).toMatchObject({ kind: 'list', request: null });
    const loading = parsePanelsChanged(fixture.loading);
    if (loading.kind !== 'list') throw new Error('a list');
    expect(isLoadingList(loading.list)).toBe(true);
    expect(loading.list.error).toBe(PANELS_LOADING);
    expect(parsePanelsChanged(fixture.panel)).toMatchObject({
      kind: 'panel',
      request: '9',
      panel: { id: 'notes', revision: '12', source: '# Notes\n', state: 'validated', descriptor: null, result: null },
    });
    expect(parsePanelsChanged(fixture.error)).toEqual({
      kind: 'error',
      hostId: 'host-1',
      request: '10',
      code: 'unknown_panel',
      message: 'the space has no panel gone',
    });
    expect(parsePanelsChanged(fixture.reopened)).toEqual({
      kind: 'reopened',
      hostId: 'host-1',
      request: '13',
      space: '/work',
      panel: 'old',
    });
    expect(parsePanelsChanged(fixture.disconnected)).toEqual({ kind: 'disconnected', hostId: 'host-1', nativeSession: '1' });
  });

  it('keeps selection values as canonical text and distinguishes operational errors', () => {
    for (const name of ['selectionApplied', 'selectionIgnored', 'selectionRefused', 'selectionUnavailable', 'selectionCleared'] as const) {
      expect(parsePanelsChanged(fixture[name])).toEqual(fixture[name]);
    }
    expect(() => parsePanelsChanged({ ...fixture.selectionApplied, nativeSession: 1 })).toThrow();
    expect(() => parsePanelsChanged({ ...fixture.selectionApplied, valueJson: {} })).toThrow();
    expect(() => parsePanelsChanged({ ...fixture.selectionCleared, reason: 'gesture' })).toThrow();
  });

  it('parses lifetime, closed and pinned', () => {
    const listed = parsePanelsChanged(fixture.list);
    if (listed.kind !== 'list') throw new Error('a list');
    expect(listed.list.panels.map((p) => p.lifetime)).toEqual(['persistent', 'scratch']);
    expect(parsePanelsChanged(fixture.closed)).toEqual({
      kind: 'closed',
      hostId: 'host-1',
      request: '11',
      space: '/work',
      panel: 'notes',
    });
    expect(parsePanelsChanged(fixture.pinned)).toEqual({
      kind: 'pinned',
      hostId: 'host-1',
      request: '12',
      space: '/work',
      panel: 'notes',
    });
    const entry = (fixture.list['list'] as { panels: Record<string, unknown>[] }).panels[0] ?? {};
    const withLifetime = (lifetime: unknown): unknown => ({
      ...fixture.list,
      list: { ...(fixture.list['list'] as object), panels: [{ ...entry, lifetime }] },
    });
    expect(() => parsePanelsChanged(withLifetime(null))).toThrow('lifetime');
    expect(() => parsePanelsChanged(withLifetime('forever'))).toThrow('lifetime');
    expect(() => parsePanelsChanged(withLifetime(undefined))).toThrow('lifetime');
    expect(() => parsePanelsChanged({ ...fixture.closed, space: 3 })).toThrow('space');
    expect(() => parsePanelsChanged({ ...fixture.pinned, request: 12 })).toThrow();
  });

  it('a list parses its closed panels', () => {
    const listed = parsePanelsChanged(fixture.list);
    if (listed.kind !== 'list') throw new Error('a list');
    expect(listed.list.closedPanels).toEqual([{ id: 'old', title: 'Old diagram', renderer: 'mermaid' }]);
    const untitled = {
      ...fixture.list,
      list: { ...(fixture.list['list'] as object), closedPanels: [{ id: 'bare', title: null, renderer: 'markdown' }] },
    };
    const parsed = parsePanelsChanged(untitled);
    if (parsed.kind !== 'list') throw new Error('a list');
    expect(parsed.list.closedPanels).toEqual([{ id: 'bare', title: null, renderer: 'markdown' }]);
    expect(closedPanelLabel(listed.list, 'old')).toBe('Old diagram');
    expect(closedPanelLabel(parsed.list, 'bare')).toBe('bare');
    expect(closedPanelLabel(null, 'old')).toBe('old');
  });

  it('a list without closedPanels is refused', () => {
    const { closedPanels: _dropped, ...without } = fixture.list['list'] as Record<string, unknown>;
    expect(() => parsePanelsChanged({ ...fixture.list, list: without })).toThrow('closedPanels');
  });

  it('keeps a revision above 2^53 exact', () => {
    const listed = parsePanelsChanged(fixture.list);
    if (listed.kind !== 'list') throw new Error('a list');
    expect(listed.list.panels[0]?.revision).toBe('9007199254740993');
  });

  it('rejects malformed events', () => {
    expect(() => parsePanelsChanged({ kind: 'nope', hostId: 'h' })).toThrow();
    expect(() => parsePanelsChanged({ ...fixture.panel, panel: { ...(fixture.panel['panel'] as object), state: 'bogus' } })).toThrow();
    expect(() => parsePanelsChanged({ ...fixture.error, request: 10 })).toThrow();
  });
});

describe('panelEntry and tabLabel', () => {
  it('a null list is loading', () => {
    expect(panelEntry(null, 'a')).toEqual({ kind: 'loading' });
    expect(tabLabel(null, 'a')).toBe('a');
  });

  it('a listed panel is listed and shows its title', () => {
    const l = list([summary({ id: 'a', title: 'Alpha' })]);
    expect(panelEntry(l, 'a')).toMatchObject({ kind: 'listed' });
    expect(tabLabel(l, 'a')).toBe('Alpha');
  });

  it('names the worktree a local changes panel shows', () => {
    const labelled = (worktree: string | undefined, branch: string | null, at: string | undefined, title: string | null = 'Local changes') => {
      const made = changesSummary(changesAnnouncement('10', { branch, ...(at === undefined ? {} : { worktree: at }) }), { title });
      const plugin = { ...made.plugin!, ...(worktree === undefined ? {} : { worktree }) };
      return tabLabel(list([{ ...made, plugin }]), made.id);
    };
    expect(labelled(undefined, 'topic', undefined)).toBe('Local changes');
    expect(labelled('/w/one', 'feat/one', '/w/one')).toBe('Local changes · feat/one');
    expect(labelled('/w/one', null, '/w/one')).toBe('Local changes · one');
    // The branch of the folder shown before is no name for this one.
    expect(labelled('/w/one', 'topic', undefined)).toBe('Local changes · one');
    expect(labelled('/w/one', 'feat/one', '/w/one', null)).toBe('local-changes · feat/one');
  });

  it('a removed panel and an unknown id are missing', () => {
    const l = list([summary({ id: 'a', state: 'removed', title: 'Gone' })]);
    expect(panelEntry(l, 'a')).toEqual({ kind: 'missing' });
    expect(panelEntry(l, 'b')).toEqual({ kind: 'missing' });
    expect(tabLabel(l, 'a')).toBe('a');
  });

  it('a skipped id gives its reason', () => {
    const l = list([], [{ panel: 'x', reason: 'bad' }]);
    expect(panelEntry(l, 'x')).toEqual({ kind: 'skipped', reason: 'bad' });
  });

  it('a removed entry that is also skipped is skipped', () => {
    const l = list([summary({ id: 'a', state: 'removed' })], [{ panel: 'a', reason: 'r' }]);
    expect(panelEntry(l, 'a')).toEqual({ kind: 'skipped', reason: 'r' });
  });
});
