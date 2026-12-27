import { describe, expect, it } from 'vitest';
import { parsePanelsChanged } from '../../src/model/panels';
import { loadPanelsEventFixture } from '../support/memoryPanelPort';

const fixture = loadPanelsEventFixture();

const listing = fixture.spacePlugins['plugins'] as Record<string, unknown>;
const withPlugins = (plugins: unknown): unknown => ({ ...fixture.spacePlugins, plugins });
const entries = listing['plugins'] as Record<string, unknown>[];
const withEntry = (change: Record<string, unknown>): unknown =>
  withPlugins({ ...listing, plugins: [{ ...entries[0], ...change }, entries[1]] });
const types = entries[0]?.['types'] as Record<string, unknown>[];
const params = types[0]?.['params'] as Record<string, unknown>[];
const withParam = (change: Record<string, unknown>): unknown =>
  withEntry({ types: [{ ...types[0], params: [{ ...params[0], ...change }] }] });
const withSettings = (change: Record<string, unknown>): unknown =>
  withPlugins({ ...listing, settings: { ...(listing['settings'] as object), ...change } });

describe('parsePanelsChanged space_plugins', () => {
  it('parses_the_shared_fixture', () => {
    const parsed = parsePanelsChanged(fixture.spacePlugins);
    if (parsed.kind !== 'space_plugins') throw new Error('space_plugins');
    expect(parsed).toMatchObject({ hostId: 'host-1', request: '17' });
    const { plugins } = parsed;
    expect(plugins.space).toBe('/work');
    expect(plugins.skipped).toEqual([
      { plugin: 'big@1', reason: "the plugin list is larger than one frame; this plugin isn't listed" },
    ]);
    expect(plugins.settings.state).toBe('loaded');
    expect(plugins.settings.reason).toBeNull();
    expect([...plugins.settings.values]).toEqual([
      ['gh.draft', false],
      ['gh.limit', 30],
      ['gh.state', 'open'],
    ]);
    const [gh, old] = plugins.plugins;
    expect(gh).toMatchObject({
      name: 'gh',
      major: 1,
      release: '1.2.0',
      scope: 'host',
      description: 'GitHub panels',
      availability: 'available',
      message: null,
    });
    expect(old).toMatchObject({
      scope: 'project',
      description: null,
      availability: 'lockfile_mismatch',
      message: 'the lockfile names another release',
      types: [],
    });
    const [type] = gh?.types ?? [];
    expect(type).toMatchObject({
      reference: 'gh@1/prs',
      panelType: 'prs',
      title: 'Pull requests',
      produces: 'combine/row@1',
    });
    expect(type?.params[0]).toEqual({
      name: 'state',
      kind: 'string',
      title: 'State',
      description: 'Which pull requests',
      required: true,
      default: 'open',
      enumValues: ['open', 'closed'],
      constValue: null,
      minimum: null,
      maximum: null,
      minLength: null,
      maxLength: null,
      pattern: null,
      format: null,
      setting: 'gh.state',
    });
    expect(type?.params[1]).toMatchObject({ kind: 'integer', default: 30, minimum: 1, maximum: 100 });
    expect(type?.params[2]).toMatchObject({
      constValue: true,
      minLength: 1,
      maxLength: 64,
      pattern: '^[a-z]+$',
      format: 'uri',
    });
  });

  it('parses_a_push_with_no_request', () => {
    const parsed = parsePanelsChanged({ ...fixture.spacePlugins, request: null });
    expect(parsed).toMatchObject({ kind: 'space_plugins', request: null });
  });

  it('refuses_an_unknown_availability_state_scope_type_or_format', () => {
    expect(() => parsePanelsChanged(withEntry({ availability: 'broken' }))).toThrow('availability');
    expect(() => parsePanelsChanged(withEntry({ scope: 'user' }))).toThrow('scope');
    expect(() => parsePanelsChanged(withSettings({ state: 'stale' }))).toThrow('state');
    expect(() => parsePanelsChanged(withParam({ type: 'object' }))).toThrow('type');
    expect(() => parsePanelsChanged(withParam({ format: 'email' }))).toThrow('format');
  });

  it('refuses_a_value_that_is_not_a_scalar', () => {
    expect(() => parsePanelsChanged(withParam({ default: { a: 1 } }))).toThrow('default');
    expect(() => parsePanelsChanged(withParam({ default: [1] }))).toThrow('default');
    expect(() => parsePanelsChanged(withParam({ enum: ['a', null] }))).toThrow('enum[1]');
    expect(() => parsePanelsChanged(withParam({ const: {} }))).toThrow('const');
    expect(() => parsePanelsChanged(withParam({ minimum: '1' }))).toThrow('minimum');
    expect(() => parsePanelsChanged(withSettings({ values: { 'gh.state': null } }))).toThrow('gh.state');
    expect(() => parsePanelsChanged(withSettings({ values: { 'gh.state': ['open'] } }))).toThrow('gh.state');
  });

  it('refuses_a_missing_field', () => {
    const { settings: _settings, ...noSettings } = listing;
    expect(() => parsePanelsChanged(withPlugins(noSettings))).toThrow('settings');
    expect(() => parsePanelsChanged(withParam({ setting: undefined }))).toThrow('setting');
    expect(() => parsePanelsChanged(withEntry({ message: undefined }))).toThrow('message');
    expect(() => parsePanelsChanged({ ...fixture.spacePlugins, request: undefined })).toThrow();
  });

  it('keeps_plugin_text_as_it_came', () => {
    const text = '  <b>bold</b>\n';
    const parsed = parsePanelsChanged(withEntry({ description: text }));
    if (parsed.kind !== 'space_plugins') throw new Error('space_plugins');
    expect(parsed.plugins.plugins[0]?.description).toBe(text);
  });
});

describe('parsePanelsChanged created and setting_saved', () => {
  it('parses_the_shared_fixture', () => {
    expect(parsePanelsChanged(fixture.created)).toEqual({
      kind: 'created',
      hostId: 'host-1',
      request: '18',
      space: '/work',
      panel: 'panel-3',
    });
    expect(parsePanelsChanged(fixture.settingSaved)).toEqual({
      kind: 'setting_saved',
      hostId: 'host-1',
      request: '19',
      space: '/work',
      key: 'gh.state',
      approved: false,
    });
  });

  it('refuses_a_malformed_reply', () => {
    expect(() => parsePanelsChanged({ ...fixture.created, panel: 3 })).toThrow('panel');
    expect(() => parsePanelsChanged({ ...fixture.settingSaved, approved: 'yes' })).toThrow('approved');
    expect(() => parsePanelsChanged({ ...fixture.settingSaved, request: 19 })).toThrow();
  });

  it('names_the_new_kinds_in_the_unknown_kind_error', () => {
    expect(() => parsePanelsChanged({ kind: 'other', hostId: 'h' })).toThrow('"space_plugins", "created", "files", "file_base", "snippet", "worktrees", "worktree_count", "worktree_chosen", "setting_saved"');
  });
});
