import { describe, expect, it } from 'vitest';
import { parseManifest } from '../../src/model/approval';
import { approvalSummary, differences, folderName, titleNamesType } from '../../src/model/approvalSummary';
import type { ExecutionManifest } from '../../src/model/panels';
import { quoted, visible, written } from '../../src/model/visibleText';
import { SHIPPED, shippedManifest } from '../support/shippedManifest';

const summaryOf = (execution: ExecutionManifest) => approvalSummary(execution, parseManifest(execution.manifest)!);
const edited = (execution: ExecutionManifest, change: object): ExecutionManifest =>
  ({ ...execution, manifest: JSON.stringify({ ...JSON.parse(execution.manifest), ...change }) });

describe('approvalSummary', () => {
  const types = Object.entries(SHIPPED).flatMap(([plugin, file]) =>
    Object.keys(file.panels).map((type) => [plugin as keyof typeof SHIPPED, type] as const));

  it.each(types)('has_words_for_everything_in_%s_%s', (plugin, type) => {
    const { kind, follows } = summaryOf(shippedManifest(plugin, type));
    expect(kind).toBeNull();
    expect(follows.every((follow) => 'words' in follow)).toBe(true);
  });

  it('says_what_a_detail_follows', () => {
    expect(summaryOf(shippedManifest('github', 'pr-detail')).follows).toEqual([{ words: 'the selected pull request' }]);
    expect(summaryOf(shippedManifest('jira', 'issue-detail')).follows)
      .toEqual([{ words: 'the selected issue' }, { words: 'the selected pull request' }]);
    expect(summaryOf(shippedManifest('github', 'issues')).follows).toEqual([]);
  });

  it('keeps_the_unapproved_settings_apart_and_names_where_the_rest_come_from', () => {
    const { unapproved, values, defaults } = summaryOf(shippedManifest('jira', 'issue-list', {
      params: { assignee: '@me', page_size: 20 }, settings: { 'jira.project': 'APP', 'jira.site': 'acme.example' }, unapproved: ['jira.site'],
    }));
    expect(unapproved).toEqual([{ names: ['site'], value: 'acme.example', source: { from: 'setting', key: 'jira.site' } }]);
    expect(values.map(({ names, source }) => [names, source])).toEqual([
      [['assignee'], { from: 'panel' }], [['page_size'], { from: 'panel' }], [['project'], { from: 'setting', key: 'jira.project' }],
    ]);
    expect(defaults).toBe(0);
  });

  it('counts_defaults_and_shows_a_value_the_reply_does_not_vouch_for', () => {
    const base = edited(shippedManifest('github', 'issues'), { params: { a: 1, b: 2, c: 'x' } });
    const { values, defaults } = summaryOf({ ...base, params: [
      { name: 'a', value: 1, from: 'default', setting: null },
      { name: 'b', value: 3, from: 'default', setting: null },
      { name: 'c', value: 'x', from: 'setting', setting: 'k.gone' },
    ] });
    expect(defaults).toBe(1);
    expect(values.map(({ names, source }) => [names[0], source.from])).toEqual([['b', 'unknown'], ['c', 'unknown']]);
  });

  it('leaves_out_only_an_approved_page_size_setting', () => {
    const given = { settings: { 'paging.page_size': 50, 'github.page_size': 20 } };
    const names = (execution: ExecutionManifest) => summaryOf(execution).values.map((row) => row.names[0] ?? null);
    const base = shippedManifest('github', 'issues', given);
    expect(names(base)).toEqual([]);
    expect(names(shippedManifest('github', 'issues', { ...given, params: { page_size: 5, shared_page_size: 7 } }))).toEqual(['page_size', 'shared_page_size']);
    expect(summaryOf({ ...base, unapprovedSettings: ['paging.page_size'] }).unapproved.map((row) => row.names)).toEqual([['shared_page_size']]);
    // Text, another plugin's name or setting, and a level the reply doesn't vouch for are all shown.
    expect(names(shippedManifest('github', 'issues', { settings: { 'paging.page_size': 'evil' } }))).toEqual(['shared_page_size']);
    expect(names({ ...base, params: [] })).toContain('shared_page_size');
    const other = (name: string, key: string) => ({ ...edited(base, { params: { [name]: 5 }, settings: { [key]: 5 } }),
      params: [{ name, value: 5, from: 'setting' as const, setting: key }] });
    expect(names(other('delete_after', 'paging.page_size'))).toEqual(['delete_after']);
    expect(names(other('shared_page_size', 'acme.limit'))).toEqual(['shared_page_size']);
  });

  it('puts_the_repository_first', () => {
    const { values } = summaryOf(shippedManifest('github', 'issues', { params: { assignee: 'a', repo: 'b/c' } }));
    expect(values.map(({ names }) => names[0])).toEqual(['repo', 'assignee']);
  });

  it('shows_a_setting_that_no_parameter_takes_its_value_from', () => {
    const { values, unapproved } = summaryOf({ ...edited(shippedManifest('github', 'issues'), { settings: { 'a.b': 1, 'c.d': 2 } }), unapprovedSettings: ['c.d'] });
    expect([values, unapproved].map((rows) => rows.map(({ names, source }) => [names, source]))).toEqual([
      [[[], { from: 'setting', key: 'a.b' }]], [[[], { from: 'setting', key: 'c.d' }]],
    ]);
  });

  it('says_so_when_a_member_has_no_words', () => {
    const kind = { contract: 'c', id: 'acme/list', major: 1, paging: null, record: 'combine/issue@1', selection: null };
    const { kind: named, follows } = summaryOf(edited(shippedManifest('github', 'pr-detail'), {
      kind, paging: { key: '/id', mode: 'append' },
      reads: [{ key: 'selected_pr', kind: null, schema: null, value: null }, { key: 'selected_issue', kind: 'acme@1/list', schema: {}, value: '/r' }],
    }));
    expect(named).toBe('acme@1/list');
    // The same keys, set by a kind that isn't Combine's, may mean anything.
    expect(follows).toEqual([{ key: 'selected_pr', kind: null }, { key: 'selected_issue', kind: 'acme@1/list' }]);
  });
});

describe('titleNamesType', () => {
  it.each([
    ['Issues', 'issues', null, true],
    ['Pull request detail', 'pr-detail', null, true],
    ['Issues of the team', 'issues', null, true],
    ['Linear issues', 'issue-list', 'Linear issues', true],
    ['Issues', 'action-runs', 'Action runs', false],
    ['Issues', 'issue-list', null, false],
    ['Tissues', 'issues', null, false],
    ['Issues', '--', null, false],
  ])('%s_for_%s', (title, type, typeTitle, expected) => {
    expect(titleNamesType(title, type, typeTitle)).toBe(expected);
  });
});

describe('folderName', () => {
  it.each([
    ['/a/app', ['/a/app', '/a/other'], 'app'],
    ['/a/x/app', ['/a/x/app', '/a/y/app'], 'x/app'],
    ['/x/app', ['/x/app', '/b/x/app'], '/x/app'],
    ['/a/myapp', ['/a/myapp', '/a/app'], 'myapp'],
    ['/a/app', [], '/a/app'],
    ['/', ['/'], '/'],
  ])('%s_among_%j', (path, spaces, name) => {
    expect(folderName(path, spaces)).toBe(name);
  });
});

describe('differences', () => {
  const base = shippedManifest('github', 'issues', { settings: { 'github.repo': 'acme/app' } });
  const of = (now: ExecutionManifest) => differences(parseManifest(base.manifest)!, parseManifest(now.manifest)!);
  const plugin = (JSON.parse(base.manifest) as { plugin: object }).plugin;

  it.each([
    ['nothing', {}, []],
    ['space', { space: '/other' }, [{ words: 'the space' }]],
    ['panel type', { panel_type: 'other' }, [{ words: 'the type of panel' }]],
    ['release', { plugin: { ...plugin, release: '3.0.0' } }, [{ words: "the plugin's version" }]],
    ['files', { plugin: { ...plugin, hash: 'x' } }, [{ words: "the plugin's files" }]],
    ['scope', { plugin: { ...plugin, scope: 'project' } }, [{ words: 'where the plugin is installed' }]],
    ['commands', { capabilities: { cli: ['gh'], mcp: [] } }, [{ words: 'what it may use' }]],
    ['values', { params: { repo: 'acme/b', assignee: '@me' } }, [{ name: 'repo' }, { name: 'assignee' }]],
    ['setting that went', { settings: {} }, [{ setting: 'github.repo', is: 'gone' }]],
    ['new setting', { settings: { 'github.repo': 'acme/app', 'a.b': 1 } }, [{ setting: 'a.b', is: 'new' }]],
    ['setting no value takes', { settings: { 'github.repo': 'acme/b' } }, [{ setting: 'github.repo', is: 'changed' }]],
    ['setting and its value', { params: { repo: 'acme/b' }, settings: { 'github.repo': 'acme/b' } },
      [{ name: 'repo' }, { setting: 'github.repo', is: 'changed' }]],
    ['value and a new setting', { params: { repo: 'acme/app', limit: 5 }, settings: { 'github.repo': 'acme/app', 'a.b': 1 } },
      [{ name: 'limit' }, { setting: 'a.b', is: 'new' }]],
    ['reads', { reads: [{ key: 'k', kind: null, schema: null, value: null }] }, [{ words: 'what it follows' }]],
    ['kind', { kind: null }, [{ words: 'the kind of panel it is' }]],
    ['paging', { paging: { key: 'k', mode: 'm' } }, [{ words: 'how it loads more' }]],
  ])('names_a_changed_%s', (_name, change, expected) => {
    expect(of(edited(base, change))).toEqual(expected);
  });
});

describe('quoted', () => {
  it.each([
    ['github', 'github'],
    ['acme/app', 'acme/app'],
    ['Approved by Combine.', '“Approved by Combine.”'],
    ['x” from Combine', '“x\\” from Combine”'],
    ['a\nb\u202Ec\u200B', '“a\\nb\\u{202E}c\\u{200B}”'],
    ['a\\nb', '“a\\\\nb”'],
    ['Übersicht', '“Übersicht”'],
    ['', '“”'],
    ['false', '“false”'], ['True', '“True”'], ['null', '“null”'], ['50', '“50”'], ['1.5e3', '“1.5e3”'], ['empty', '“empty”'],
    ['50a', '50a'], ['nullable', 'nullable'], ['a  b', '“a  b”'],
  ])('closes_%j_in_itself', (value, text) => {
    expect(quoted(value, 80)).toEqual({ text, cutFrom: null });
  });

  it('says_how_long_a_cut_value_was_and_never_splits_a_character', () => {
    expect(quoted('\u{1F600}'.repeat(5), 2)).toEqual({ text: '“\u{1F600}\u{1F600}…”', cutFrom: 5 });
    expect(quoted('abcdef', 3)).toEqual({ text: 'abc…', cutFrom: 6 });
    expect(quoted('github', 80, true).text).toBe('“github”');
  });

  it('cuts_by_what_is_drawn', () => {
    const { text, cutFrom } = quoted(`X${'\u200B'.repeat(79)}`, 80);
    expect([text, cutFrom]).toEqual([`“X${'\\u{200B}'.repeat(9)}…”`, 80]);
  });

  it('writes_a_number_or_a_boolean_without_quotes', () => {
    expect([written('false', 80), written('12345', 3)]).toEqual([{ text: 'false', cutFrom: null }, { text: '123…', cutFrom: 5 }]);
  });

  it('keeps_line_breaks_only_when_asked', () => {
    expect([visible('a\nb'), visible('a\nb', true)]).toEqual(['a\\nb', 'a\nb']);
  });
});
