// @vitest-environment node
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { agoText } from '../../../src/model/records';
import {
  DEFAULT_COLLAPSIBLE,
  DEFAULT_DWELL_MS,
  DEFAULT_FILTER,
  DEFAULT_PAGING,
  DEFAULT_THRESHOLD,
  DEFAULT_TIME_FORMAT,
  DEFAULT_TONE,
  FORMATTERS,
  bindView,
  errorText,
  formatPointer,
  parseBinding,
  parsePointer,
  resolvePointer,
} from '../../../src/renderers/view/binder';
import type {
  BindInputs,
  BindResult,
  Binding,
  BindingParse,
  BoundAction,
  BoundColumn,
  BoundItem,
  BoundNode,
  BoundOn,
  BoundRow,
  BoundVisibility,
  Formatter,
  Paging,
  PointerParse,
  TemplatePart,
  TimeFormat,
  Tone,
  ViewError,
  Zone,
} from '../../../src/renderers/view/binder';

const fixtureDir = resolve(import.meta.dirname, '../../fixtures/binder');
const NOW = 1796558400000;

interface Fixture {
  name: string;
  view: unknown;
  records: unknown[];
  inputs: BindInputs;
  expected: { tree: BoundNode | null } | { errors: ViewError[] };
}

function fixtureFiles(): string[] {
  return readdirSync(fixtureDir)
    .filter((name) => name.endsWith('.json'))
    .sort();
}

function loadFixture(file: string): Fixture {
  return JSON.parse(readFileSync(join(fixtureDir, file), 'utf8')) as Fixture;
}

function bindFixture(fixture: Fixture): BindResult {
  return bindView(fixture.view, fixture.records, fixture.inputs);
}

function bindOne(view: unknown, record: unknown, zone: Zone = 0): BindResult {
  return bindView(view, [record], { now_ms: NOW, zone });
}

function text(value: string): { node: 'text'; value: string } {
  return { node: 'text', value };
}

function boundText(result: BindResult): string {
  if (!result.ok || result.tree === null || result.tree.node !== 'text') {
    throw new Error('expected a bound text node');
  }
  return result.tree.text;
}

describe('review threads of a diff', () => {
  const comment = {
    author: 'ada', created_at: '2026-01-01T00:00:00Z', url: 'https://example.com/1',
    body_markdown: 'Why?', cut: false, hidden: false,
  };
  const thread = {
    id: 'one', url: 'https://example.com/1', side: 'new', start: 2, end: 3,
    was: { start: 2, end: 3, lines: [{ text: 'a', changed: true, cut: false }] },
    resolved: false, outdated: false, comments: [comment], comments_total: 1,
  };
  const bind = (threads: unknown) =>
    bindOne({ node: 'diff', patch: '/patch', threads: '/threads' }, { patch: '', threads });
  const withThread = (over: object) => ({ items: [{ ...thread, ...over }], total: 1 });

  it.each<[string, unknown, string, string]>([
    ['not an object', [], '', 'must be an object'],
    ['no items', { total: 0 }, '/items', 'must be a list of 0 to 100 entries'],
    ['too many items', { items: new Array(101).fill(thread), total: 101 }, '/items', 'must be a list of 0 to 100 entries'],
    ['a bad total', { items: [], total: -1 }, '/total', 'must be a number, 0 or more'],
    ['a bad count of all', { items: [], total: 0, all: { total: 1 } }, '/all/loaded', 'must be a number, 0 or more'],
    ['a thread that is null', { items: [null], total: 1 }, '/items/0', 'must be an object'],
    ['no id', withThread({ id: undefined }), '/items/0/id', 'must be a string'],
    ['a script URL', withThread({ url: 'javascript:alert(1)' }), '/items/0/url', 'must be an https URL'],
    ['a plain http URL', withThread({ url: 'http://example.com/1' }), '/items/0/url', 'must be an https URL'],
    ['an unknown side', withThread({ side: 'left' }), '/items/0/side', 'must be old or new'],
    ['a line 0', withThread({ end: 0 }), '/items/0/end', 'must be a line number'],
    ['a start past the end', withThread({ start: 4 }), '/items/0/start', 'must be a line up to end'],
    ['a start without an end', withThread({ end: null }), '/items/0/start', 'must be a line up to end'],
    ['a text for a flag', withThread({ resolved: 'no' }), '/items/0/resolved', 'must be true or false'],
    ['an empty quote', withThread({ was: { start: 1, end: 1, lines: [] } }), '/items/0/was/lines', 'must be a list of 1 to 20 entries'],
    ['a quote that ends before it starts', withThread({ was: { ...thread.was, start: 4 } }), '/items/0/was/start', 'must be a line up to end'],
    ['a quoted line without a text', withThread({ was: { start: 1, end: 1, lines: [{ changed: true, cut: false }] } }), '/items/0/was/lines/0/text', 'must be a string'],
    ['no comments', withThread({ comments: [] }), '/items/0/comments', 'must be a list of 1 to 10 entries'],
    ['no comments counted', withThread({ comments_total: 0 }), '/items/0/comments_total', 'must be a number, 1 or more'],
    ['a comment with a bad URL', withThread({ comments: [comment, { ...comment, url: 'https://' }] }), '/items/0/comments/1/url', 'must be an https URL'],
    ['a comment without a text', withThread({ comments: [{ ...comment, body_markdown: null }] }), '/items/0/comments/0/body_markdown', 'must be a string'],
  ])('refuses %s with its path', (_, threads, pointer, message) => {
    expect(bind(threads)).toEqual({
      ok: false, errors: [{ at: 'result', pointer: `/0/threads${pointer}`, message }],
    });
  });

  it('gives no threads to a View that has no pointer to them', () => {
    expect(bindOne({ node: 'diff', patch: '/patch' }, { patch: '', threads: 'bad' }))
      .toEqual({ ok: true, tree: { node: 'diff', patch: '' } });
  });
});

describe('emit payload binding', () => {
  const emit = (payload: unknown) => ({ type: 'emit', topic: 'plugin/choices/chosen', payload });

  it('detaches own JSON data from the exact nested item, preserving types and literal strings', () => {
    const payload = JSON.parse('{"id":7,"flags":[true,null],"__proto__":{"text":"{/title}"}}');
    const item = { title: 'choice', 'part/a~b': payload };
    const result = bindOne({
      node: 'list',
      items: '/choices',
      item: { node: 'text', value: '/title' },
      on: { click: [emit('/part~1a~0b'), emit('')] },
    }, { choices: [item], 'part/a~b': { wrong: true } });
    const tree = result.ok ? result.tree : null;
    if (tree?.node !== 'list') throw new Error('expected a bound list');
    const actions = tree.items[0]?.on?.click;
    expect(actions).toEqual([emit(payload), emit(item)]);
    payload.flags.push(false);
    expect(actions).toEqual([
      emit(JSON.parse('{"id":7,"flags":[true,null],"__proto__":{"text":"{/title}"}}')),
      emit(JSON.parse('{"title":"choice","part/a~b":{"id":7,"flags":[true,null],"__proto__":{"text":"{/title}"}}}')),
    ]);
  });

  it('drops only unavailable actions, including inherited array indices and cap failures', () => {
    const inheritedItem = [{ id: 2 }];
    const list: unknown[] = new Array(1);
    Object.setPrototypeOf(list, Object.assign(Object.create(Array.prototype), inheritedItem));
    const nested = (layers: number): object =>
      layers === 1 ? {} : layers % 2 === 0 ? { nested: nested(layers - 1) } : [nested(layers - 1)];
    // The root counts as a level, and {"text":""} costs 11 bytes.
    const exact = { text: 'é'.repeat(8186) + 'a' };
    const deep = nested(32);
    const record = Object.assign(Object.create({ inherited: { id: 1 } }), {
      list, scalar: 7, array: [], exact, deep,
      oversize: { text: exact.text + 'a' }, tooDeep: { extra: deep },
    });
    const result = bindOne({
      ...text('Still visible'),
      on: {
        click: [emit('/inherited'), emit('/list/0'), emit('/scalar'), emit('/array'),
          emit('/exact'), emit('/deep'), emit('/oversize'), emit('/tooDeep')],
        key: { 'Ctrl+a': [emit('/missing')] },
        context_menu: [emit('/missing'), { type: 'refresh' }],
      },
    }, record);
    expect(result).toEqual({
      ok: true,
      tree: {
        node: 'text', text: 'Still visible', tone: 'neutral',
        on: { click: [emit(exact), emit(deep)], context_menu: [{ type: 'refresh' }] },
      },
    });
  });
});

describe('conformance fixtures', () => {
  const files = fixtureFiles();

  it('has at least 25 fixtures, including nested-lists and empty-view', () => {
    expect(files.length).toBeGreaterThanOrEqual(25);
    expect(files).toContain('nested-lists.json');
    expect(files).toContain('empty-view.json');
    expect(files).toContain('related-links.json');
  });

  it.each(files)('%s binds to its expected result', (file) => {
    const fixture = loadFixture(file);
    expect(fixture.name).toBe(file.replace(/\.json$/, ''));
    const result = bindFixture(fixture);
    if ('tree' in fixture.expected) {
      expect(result).toEqual({ ok: true, tree: fixture.expected.tree });
    } else {
      expect(result).toEqual({ ok: false, errors: fixture.expected.errors });
    }
  });

  it('binds the same under a stubbed environment and under any clock', () => {
    const all = files.map(loadFixture);
    const run = (): BindResult[] => all.map(bindFixture);
    const baseline = run();

    const thrower = (): never => {
      throw new Error('the environment was read');
    };
    const globals = globalThis as Record<string, unknown>;
    const saved = new Map<string, PropertyDescriptor | undefined>();
    for (const name of ['Date', 'Intl']) {
      saved.set(name, Object.getOwnPropertyDescriptor(globals, name));
      Object.defineProperty(globals, name, { configurable: true, get: thrower });
    }
    const localeString = Number.prototype.toLocaleString;
    const localeCompare = String.prototype.localeCompare;
    let stubbed: BindResult[] = [];
    try {
      Number.prototype.toLocaleString = thrower;
      String.prototype.localeCompare = thrower;
      stubbed = run();
    } finally {
      Number.prototype.toLocaleString = localeString;
      String.prototype.localeCompare = localeCompare;
      for (const [name, descriptor] of saved) {
        if (descriptor === undefined) Reflect.deleteProperty(globals, name);
        else Object.defineProperty(globals, name, descriptor);
      }
    }
    expect(stubbed).toEqual(baseline);

    vi.useFakeTimers();
    try {
      vi.setSystemTime(0);
      const atZero = run();
      vi.setSystemTime(9e12);
      const late = run();
      expect(atZero).toEqual(baseline);
      expect(late).toEqual(baseline);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('related link binding', () => {
  const url = { node: 'link', label: 'Browser', url: '/url' };
  const related = { node: 'link', label: 'Detail', related_ref: true };
  const issue = { type: 'issue', ref: { backend: 'github', site: 'github.com', scope: 'acme/widget', id: '1' } };

  it.each([undefined, null, '', false, 27, {}, []].map((value) => ({ value })))(
    'omits an optional URL for %j', ({ value }) => {
      expect(bindOne({ ...url, optional: true }, { url: value }))
        .toEqual({ ok: true, tree: { node: 'link', label: '' } });
    },
  );

  it('keeps the legacy URL bound shape, scalar conversion and error', () => {
    expect(bindOne(url, {})).toEqual({ ok: true, tree: { node: 'link', label: 'Browser', url: '' } });
    expect(bindOne(url, { url: 27 })).toEqual({ ok: true, tree: { node: 'link', label: 'Browser', url: '27' } });
    expect(bindOne(url, { url: [] })).toEqual({ ok: false, errors: [
      { at: 'result', pointer: '/0/url', message: 'must be a string, number, boolean or null' },
    ] });
    expect(bindOne({ ...url, label: '/label', tooltip: '/tip' }, { label: {}, url: [], tip: [] })).toEqual({
      ok: false, errors: [{ at: 'result', pointer: '/0/label', message: 'must be a string, number, boolean or null' }],
    });
  });

  it.each([
    ['issue', 'github', 'github.example', false],
    ['pull_request', 'github', 'github.example', false],
    ['issue', 'linear', 'linear.example', false],
    ['check', 'github', 'github.com', false],
    ['issue', 'other', 'example.test', false],
    ['issue', 'github', 'github.com', true],
    ['pull_request', 'github', 'github.com', true],
    ['issue', 'linear', 'linear.app', true],
    ['issue', 'jira', 'jira.example', true],
  ] as const)('binds %s from %s at %s only if supported', (type, backend, site, supported) => {
    expect(bindOne({ node: 'list', items: '/links', item: related }, {
      links: [{ type, ref: { ...issue.ref, backend, site } }],
    })).toEqual({
      ok: true,
      tree: {
        node: 'list', paging: 'button', items: [{
          at: '/0/links/0',
          item: { node: 'link', label: 'Detail', related_ref: supported ? { list: 'detail', index: 0 } : false },
        }],
      },
    });
  });

  it('binds only the first record and its original slot up to index 31', () => {
    const links = [...Array.from({ length: 31 }, () => ({})), issue, issue];
    const bound = bindView({
      node: 'list',
      item: { node: 'list', items: '/issue/links', item: related },
    }, [{ issue: { links } }, { issue: { links: [issue] } }], { now_ms: NOW, zone: 0 });
    const tree = bound.ok ? bound.tree : null;
    if (tree?.node !== 'list') throw new Error('expected records list');
    const first = tree.items[0]?.item;
    const second = tree.items[1]?.item;
    if (first?.node !== 'list' || second?.node !== 'list') throw new Error('expected embedded lists');
    expect(first.items.slice(31)).toEqual([
      { at: '/0/issue/links/31', item: { node: 'link', label: 'Detail', related_ref: { list: 'record', index: 31 } } },
      { at: '/0/issue/links/32', item: { node: 'link', label: '' } },
    ]);
    expect(second.items).toEqual([{ at: '/1/issue/links/0', item: { node: 'link', label: '' } }]);
  });

  it('does not offer an off-list, inherited or malformed Ref as a locator', () => {
    const list = { node: 'list', items: '/links', item: related };
    const offList = bindOne({ ...list, items: '/other/links' }, { other: { links: [issue] } });
    expect(offList).toMatchObject({ tree: { items: [{ item: { node: 'link', label: '' } }] } });
    const links = [
      Object.create(issue),
      { ...issue, ref: { ...issue.ref, id: 17 } },
      { ...issue, ref: { ...issue.ref, extra: 'identity' } },
      { ...issue, ref: { ...issue.ref, backend: 'other' } },
      { ...issue, ref: null },
    ];
    const bound = bindOne(list, { links });
    if (!bound.ok || bound.tree?.node !== 'list') throw new Error('expected links list');
    expect(bound.tree.items.map(({ item }) => item)).toEqual([
      { node: 'link', label: '' },
      { node: 'link', label: 'Detail', related_ref: false },
      { node: 'link', label: 'Detail', related_ref: false },
      { node: 'link', label: 'Detail', related_ref: false },
      { node: 'link', label: '' },
    ]);
  });
});

describe('shipped starter kinds', () => {
  const kindsDir = resolve(import.meta.dirname, '../../../../../crates/combined/src/core/kinds');
  const kindIds = [
    'combine/checks',
    'combine/diff',
    'combine/issue-detail',
    'combine/issue-list',
    'combine/pr-detail',
    'combine/pr-list',
  ];
  const { inputs, cases } = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../fixtures/starter-kinds.json'), 'utf8',
  )) as {
    inputs: BindInputs;
    cases: {
      name: string;
      kind: string;
      records: unknown[];
      expected: BoundNode;
      view_only?: true;
      page?: { next_cursor: string | null; truncated: boolean };
    }[];
  };

  it('covers exactly the six starter kinds with result records and one View-only empty case each', () => {
    expect([...new Set(cases.map(({ kind }) => kind))].sort()).toEqual(kindIds);
    expect(new Set(cases.map(({ name }) => name)).size).toBe(cases.length);
    for (const kind of kindIds) {
      const fixtures = cases.filter((fixture) => fixture.kind === kind);
      expect(fixtures.some(({ records, view_only }) => records.length > 0 && !view_only), kind).toBe(true);
      const empty = fixtures.filter(({ records }) => records.length === 0);
      expect(empty, kind).toHaveLength(1);
      expect(empty[0], kind).toHaveProperty('view_only', true);
      expect(empty[0], kind).not.toHaveProperty('page');
    }
  });

  it.each(cases)('$name binds the shipped $kind View', ({ kind, records, expected }) => {
    expect(kindIds).toContain(kind);
    const file = `${kind.slice('combine/'.length)}.json`;
    const { view } = JSON.parse(readFileSync(join(kindsDir, file), 'utf8')) as { view: unknown };
    expect(bindView(view, records, inputs)).toStrictEqual({ ok: true, tree: expected });
  });
});

describe('opt-in relative clock observation', () => {
  type ClockFixture = { name: string; view: unknown; records: unknown[] } &
    ({ relativeUntilMs: number | null } | { errorPointer: string });
  const cases = JSON.parse(
    readFileSync(resolve(import.meta.dirname, '../../fixtures/binder-relative-clock.json'), 'utf8'),
  ) as ClockFixture[];

  it.each(cases)('$name', (fixture) => {
    const { view, records } = fixture;
    const inputs = { now_ms: 250, zone: 0 };
    const legacy = bindView(view, records, inputs);
    const observed = bindView(view, records, inputs, true);
    if ('errorPointer' in fixture) {
      expect(observed).toMatchObject({ ok: false, errors: [{ pointer: fixture.errorPointer }] });
      expect(observed).toEqual(legacy);
    } else {
      expect(legacy.ok).toBe(true);
      expect(observed).toEqual({ ...legacy, relativeUntilMs: fixture.relativeUntilMs });
    }
  });
});

describe('bound values are text', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  function strings(value: unknown, found: unknown[]): void {
    found.push(value);
  }

  /** Every value the binder computed in a node, by the bound tree table's shape. */
  function boundValues(node: BoundNode, found: unknown[]): void {
    const onValues = (on: BoundOn | undefined): void => {
      if (on === undefined) return;
      const lists: BoundAction[][] = [];
      for (const [trigger, value] of Object.entries(on)) {
        if (trigger === 'key') lists.push(...Object.values(value as Record<string, BoundAction[]>));
        else if (trigger === 'appear' || trigger === 'disappear') lists.push((value as BoundVisibility).do);
        else lists.push(value as BoundAction[]);
      }
      for (const action of lists.flat()) {
        for (const [key, value] of Object.entries(action)) {
          if (key !== 'type' && !(action.type === 'emit' && key === 'payload')) strings(value, found);
        }
      }
    };
    switch (node.node) {
      case 'stack':
      case 'row':
        onValues(node.on);
        node.children.forEach((child) => boundValues(child, found));
        break;
      case 'section':
        strings(node.title, found);
        onValues(node.on);
        node.children.forEach((child) => boundValues(child, found));
        break;
      case 'empty':
        strings(node.text, found);
        break;
      case 'list':
        for (const item of node.items) {
          strings(item.at, found);
          boundValues(item.item, found);
          onValues(item.on);
        }
        break;
      case 'table':
        for (const column of node.columns) {
          strings(column.label, found);
          if (column.sort !== undefined) strings(column.sort, found);
        }
        for (const row of node.rows) {
          strings(row.at, found);
          row.cells.forEach((cell) => boundValues(cell, found));
          onValues(row.on);
        }
        break;
      case 'fields':
        onValues(node.on);
        for (const field of node.fields) {
          strings(field.label, found);
          boundValues(field.value, found);
        }
        break;
      case 'markdown':
      case 'text':
      case 'badge':
      case 'time':
        strings(node.text, found);
        onValues(node.on);
        break;
      case 'chips':
        found.push(...node.texts);
        onValues(node.on);
        break;
      case 'link':
        strings(node.label, found);
        if (node.url !== undefined) strings(node.url, found);
        break;
    }
  }

  function actionCount(on: unknown): number {
    if (typeof on !== 'object' || on === null) return 0;
    let count = 0;
    for (const [trigger, value] of Object.entries(on)) {
      if (trigger === 'key') {
        for (const list of Object.values(value as Record<string, unknown[]>)) count += list.length;
      } else if (trigger === 'appear' || trigger === 'disappear') {
        count += (value as { do: unknown[] }).do.length;
      } else count += (value as unknown[]).length;
    }
    return count;
  }

  function treeActions(node: BoundNode): number {
    switch (node.node) {
      case 'stack':
      case 'row':
      case 'section':
        return actionCount(node.on) + node.children.reduce((n, c) => n + treeActions(c), 0);
      case 'list':
        return node.items.reduce((n, i) => n + treeActions(i.item) + actionCount(i.on), 0);
      case 'table':
        return node.rows.reduce(
          (n, r) => n + r.cells.reduce((m, c) => m + treeActions(c), 0) + actionCount(r.on),
          0,
        );
      case 'fields':
        return actionCount(node.on) + node.fields.reduce((n, f) => n + treeActions(f.value), 0);
      case 'empty':
      case 'link':
        return 0;
      default:
        return actionCount(node.on);
    }
  }

  it('is a string in every fixture tree', () => {
    for (const file of fixtureFiles()) {
      const result = bindFixture(loadFixture(file));
      if (!result.ok || result.tree === null) continue;
      const found: unknown[] = [];
      boundValues(result.tree, found);
      for (const value of found) expect({ file, value, type: typeof value }).toMatchObject({ type: 'string' });
    }
  });

  it('binds a bound string verbatim, never as a template, an action or markup', () => {
    const fixture = loadFixture('text-is-never-markup.json');
    const result = bindFixture(fixture);
    if (!result.ok || result.tree === null) throw new Error('expected a tree');
    expect(JSON.stringify(result.tree)).toContain('{/secret}');
    expect(JSON.stringify(result.tree)).toContain('<img src=x onerror=alert(1)>');
    expect(treeActions(result.tree)).toBe(2);
  });

  it('refuses an action-shaped record value, and the tree has only the view\'s actions', () => {
    const action = { type: 'open_url', url: 'https://evil.test' };
    expect(bindOne(text('/act'), { act: action })).toEqual({
      ok: false,
      errors: [
        { at: 'result', pointer: '/0/act', message: 'must be a string, number, boolean or null' },
      ],
    });
    const view = {
      node: 'stack',
      children: [{ ...text('/s'), on: { click: [{ type: 'refresh' }] } }],
    };
    const result = bindOne(view, { s: JSON.stringify(action) });
    if (!result.ok || result.tree === null) throw new Error('expected a tree');
    expect(treeActions(result.tree)).toBe(1);
  });

  it('carries a bound select as a pointer string, and reads no state', () => {
    const view = { ...text('/title'), on: { click: [{ type: 'select', value: '/ref/id' }] } };
    const result = bindOne(view, { title: 't', ref: { id: 'R-1' } });
    if (!result.ok || result.tree === null || result.tree.node !== 'text') throw new Error('no tree');
    expect(result.tree.on?.click).toEqual([{ type: 'select', value: '/0/ref/id' }]);
  });

  it('keeps settings copied from the view in their JSON types', () => {
    const view = {
      node: 'section',
      title: 't',
      collapsible: false,
      children: [{ node: 'text', value: '/x', tone: 'danger' }],
      on: { appear: { do: [{ type: 'refresh' }], threshold: 0.25, dwell_ms: 500 } },
    };
    const result = bindOne(view, { x: 'a' });
    expect(result).toEqual({
      ok: true,
      tree: {
        node: 'section',
        title: 't',
        collapsible: false,
        children: [{ node: 'text', text: 'a', tone: 'danger' }],
        on: { appear: { do: [{ type: 'refresh' }], threshold: 0.25, dwell_ms: 500 } },
      },
    });
  });
});

describe('the value a change goes by', () => {
  const animate = { change: 'highlight' };
  const markOf = (node: object, record: object): string | undefined => {
    const result = bindView({ ...node, animate }, [record], { now_ms: NOW, zone: 0 });
    if (!result.ok || result.tree === null) throw new Error(JSON.stringify(result));
    return result.tree.mark;
  };
  const same = (node: object, a: object, b: object): boolean => markOf(node, a) === markOf(node, b);

  it('is there only on a piece with animate, and changes nothing else', () => {
    for (const node of [
      { node: 'text', value: '/a' }, { node: 'badge', value: '/a' }, { node: 'chips', value: '/l' },
      { node: 'time', value: '/t' }, { node: 'link', label: '/a', url: '/u' },
    ]) {
      const record = { a: 'x', l: ['x'], t: 0, u: 'https://example.com' };
      const plain = bindView(node, [record], { now_ms: NOW, zone: 0 });
      const marked = bindView({ ...node, animate }, [record], { now_ms: NOW, zone: 0 });
      if (!plain.ok || !marked.ok) throw new Error('bound');
      expect(plain.tree).not.toHaveProperty('mark');
      expect(marked.tree).toStrictEqual({ ...plain.tree, mark: expect.any(String) });
    }
  });

  it('is the record\'s value and not its text', () => {
    const text = { node: 'text', value: '{/n:number(0)} of {/of}' };
    expect(same(text, { n: 1.1, of: 2 }, { n: 1.2, of: 2 })).toBe(false);
    expect(same(text, { n: 1.1, of: 2 }, { n: 1.1, of: 3 })).toBe(false);
    expect(same(text, { n: 1.1, of: 2 }, { n: 1.1, of: 2, other: 1 })).toBe(true);
    expect(same({ node: 'badge', value: '/a' }, { a: null }, {})).toBe(true);
    expect(same({ node: 'badge', value: '/a' }, { a: '' }, {})).toBe(false);
    expect(same({ node: 'chips', value: '/a' }, { a: ['x', 'y'] }, { a: ['y', 'x'] })).toBe(false);
    expect(same({ node: 'chips', value: '/a' }, { a: ['x,y'] }, { a: ['x', 'y'] })).toBe(false);
  });

  it('is the instant of a time, however it is written or shown', () => {
    const a = { t: '2026-12-31T10:00:00Z' };
    const b = { t: '2026-12-31T05:00:00-05:00' };
    const c = { t: '2026-12-31T10:00:01Z' };
    for (const node of [
      { node: 'time', value: '/t' }, { node: 'time', value: '/t', format: 'date' },
      { node: 'text', value: '{/t:relative}' }, { node: 'text', value: 'at {/t:time}' },
    ]) {
      expect(same(node, a, b)).toBe(true);
      expect(same(node, a, c)).toBe(false);
    }
    const later = bindView({ node: 'time', value: '/t', animate }, [a], { now_ms: NOW + 3_600_000, zone: 60 });
    expect(later.ok && later.tree?.mark).toBe(markOf({ node: 'time', value: '/t' }, a));
  });

  it('is the label of a link, not its address', () => {
    const link = { node: 'link', label: '/l', url: '/u' };
    expect(same(link, { l: 'a', u: 'https://a.example' }, { l: 'a', u: 'https://b.example' })).toBe(true);
    expect(same(link, { l: 'a', u: 'https://a.example' }, { l: 'b', u: 'https://a.example' })).toBe(false);
    const optional = { node: 'link', label: 'open', url: '/u', optional: true };
    expect(same(optional, {}, { u: 'https://a.example' })).toBe(false);
  });
});

describe('defaults', () => {
  it('pins every default', () => {
    expect(DEFAULT_THRESHOLD).toBe(0.5);
    expect(DEFAULT_DWELL_MS).toBe(0);
    expect(DEFAULT_TONE).toBe('neutral');
    expect(DEFAULT_PAGING).toBe('button');
    expect(DEFAULT_TIME_FORMAT).toBe('relative');
    expect(DEFAULT_COLLAPSIBLE).toBe(true);
    expect(DEFAULT_FILTER).toBe(false);
  });

  it('fills the visibility defaults into appear and disappear', () => {
    const view = {
      ...text('/t'),
      on: {
        appear: { do: [{ type: 'refresh' }] },
        disappear: { do: [{ type: 'refresh' }], threshold: 0 },
      },
    };
    const result = bindOne(view, { t: 'x' });
    if (!result.ok || result.tree === null || result.tree.node !== 'text') throw new Error('no tree');
    expect(result.tree.on?.appear).toEqual({
      do: [{ type: 'refresh' }],
      threshold: DEFAULT_THRESHOLD,
      dwell_ms: DEFAULT_DWELL_MS,
    });
    expect(result.tree.on?.disappear?.threshold).toBe(0);
    expect(result.tree.on?.disappear?.dwell_ms).toBe(DEFAULT_DWELL_MS);
  });

  it('fills the node defaults', () => {
    expect(bindOne({ node: 'section', title: 'a', children: [] }, {})).toEqual({
      ok: true,
      tree: { node: 'section', title: 'a', collapsible: true, children: [] },
    });
    expect(bindOne({ node: 'time', value: '/t' }, {})).toEqual({
      ok: true,
      tree: { node: 'time', format: 'relative', text: '' },
    });
  });
});

describe('formatters', () => {
  it('names the six formatters', () => {
    expect(FORMATTERS).toEqual(['time', 'relative', 'number', 'bytes', 'join', 'truncate']);
  });

  it('relative is the records table age text', () => {
    const ages = [
      -86400000, -1, 0, 1, 59999, 60000, 60001, 119999, 120000, 3599999, 3600000, 3600001,
      7200000, 86400000, 172799999, 172800000, 172800001, 259200000, 86400000 * 400,
    ];
    for (const age of ages) {
      const result = bindOne(text(`{/t:relative}`), { t: NOW - age });
      expect({ age, text: boundText(result) }).toEqual({ age, text: agoText(NOW - age, NOW) });
    }
  });

  it('calls a zone function with the instant, each time it is used', () => {
    const seen: number[] = [];
    const summer = (ms: number): number => {
      seen.push(ms);
      return ms < Date.parse('2026-06-01T00:00:00Z') ? 60 : 120;
    };
    const view = { node: 'stack', children: [text('{/w:time}'), text('{/s:time}')] };
    const result = bindOne(view, { w: '2026-01-15T10:00:00Z', s: '2026-07-15T10:00:00Z' }, summer);
    expect(result).toMatchObject({
      ok: true,
      tree: { children: [{ text: '2026-01-15 11:00' }, { text: '2026-07-15 12:00' }] },
    });
    expect(seen).toEqual([Date.parse('2026-01-15T10:00:00Z'), Date.parse('2026-07-15T10:00:00Z')]);
  });

  it('shows years below 1000 and before 0 with four digits and a sign', () => {
    expect(boundText(bindOne(text('{/t:time}'), { t: '0999-01-02T03:04:05Z' }))).toBe('0999-01-02 03:04');
    expect(boundText(bindOne(text('{/t:time}'), { t: -62167219200000 - 86400000 }))).toBe('-0001-12-31 00:00');
  });

  it('takes a leap second, whatever its fraction, as the last millisecond of its minute', () => {
    const last = Date.parse('2016-12-31T23:59:59.999Z');
    const age = (t: string, now: number): string =>
      boundText(bindView(text('{/t:relative}'), [{ t }], { now_ms: now, zone: 0 }));
    const instants = ['2016-12-31T23:59:59.999Z', '2016-12-31T23:59:60Z', '2016-12-31T23:59:60.5Z',
      '2016-12-31T23:59:60.999Z', '2017-01-01T00:59:60+01:00'];
    for (const t of instants) {
      expect({ t, age: age(t, last + 59999) }).toEqual({ t, age: 'just now' });
      expect({ t, age: age(t, last + 60000) }).toEqual({ t, age: '1 min ago' });
    }
    expect(age('2016-12-31T23:59:59.000Z', last + 59999)).toBe('1 min ago');
  });

  it('takes a leap second where the record checks admit one, shown in its own minute', () => {
    for (const [leap, shown] of [
      ['2016-12-31T23:59:60Z', '2016-12-31 23:59'],
      ['2015-06-30T23:59:60.5Z', '2015-06-30 23:59'],
      ['2017-01-01T00:59:60+01:00', '2016-12-31 23:59'],
      ['2016-12-31T18:59:60-05:00', '2016-12-31 23:59'],
      ['2028-02-29T23:59:60Z', '2028-02-29 23:59'],
    ]) {
      expect({ leap, text: boundText(bindOne(text('{/t:time}'), { t: leap })) }).toEqual({ leap, text: shown });
    }
    expect(boundText(bindOne(text('{/t:time}'), { t: '2016-12-31T23:59:60.999Z' })))
      .toBe('2016-12-31 23:59');
  });

  it('refuses times that do not exist', () => {
    for (const bad of [
      '2023-02-29T00:00:00Z', '2026-13-01T00:00:00Z', '2026-12-32T00:00:00Z', '2026-12-06T24:00:00Z',
      '2026-12-06T12:60:00Z', '2026-12-06T12:00:60Z', '2026-12-06T12:00:00', '2026-12-06T12:00:00+24:00',
      '2026-12-06T12:00:00+01:60', '12/06/2026', 'yesterday', true,
      '2016-12-30T23:59:60Z', '2016-12-31T23:58:60Z', '2016-12-31T23:59:61Z',
      '2016-12-31T23:59:60+01:00', '2028-02-28T23:59:60Z', '2017-01-01T00:00:60Z',
    ]) {
      expect({ bad, result: bindOne(text('{/t:time}'), { t: bad }) }).toMatchObject({
        result: { ok: false, errors: [{ message: 'must be an RFC 3339 time or epoch milliseconds' }] },
      });
    }
    expect(bindOne(text('{/t:time}'), { t: 8.64e15 + 1 }).ok).toBe(false);
    expect(bindOne(text('{/t:time}'), { t: 8.64e15 }).ok).toBe(true);
  });

  it('refuses values of a type a formatter does not take', () => {
    const message = (binding: string, value: unknown): string | undefined => {
      const result = bindOne(text(binding), { v: value });
      return result.ok ? undefined : result.errors[0]?.message;
    };
    expect(message('{/v:number}', '1')).toBe('must be a number');
    expect(message('{/v:bytes}', -1)).toBe('must be a number, 0 or more');
    expect(message('{/v:bytes}', 'x')).toBe('must be a number, 0 or more');
    expect(message('{/v:join}', 'a')).toBe('must be a list');
    expect(message('{/v:join}', [[1]])).toBe('must be a string, number, boolean or null');
    expect(message('{/v:truncate(3)}', { a: 1 })).toBe('must be a string, number, boolean or null');
  });

  it('reports a bad list element at its own pointer', () => {
    expect(bindOne(text('{/v:join}'), { v: ['a', { x: 1 }] })).toEqual({
      ok: false,
      errors: [{ at: 'result', pointer: '/0/v/1', message: 'must be a string, number, boolean or null' }],
    });
  });
});

describe('bad inputs', () => {
  it('throws on a view the check would refuse', () => {
    expect(() => bindView({ node: 'nope' }, [{}], { now_ms: NOW, zone: 0 })).toThrow(
      'bindView needs a view the view check accepts',
    );
    expect(() => bindView([], [{}], { now_ms: NOW, zone: 0 })).toThrow();
  });

  it('throws on records that are not an array', () => {
    expect(() => bindView({}, {} as never, { now_ms: NOW, zone: 0 })).toThrow(TypeError);
  });

  it('throws a RangeError on a bad clock or zone', () => {
    const run = (inputs: BindInputs): unknown => bindView({}, [], inputs);
    expect(() => run({ now_ms: NaN, zone: 0 })).toThrow(RangeError);
    expect(() => run({ now_ms: Infinity, zone: 0 })).toThrow(RangeError);
    expect(() => run({ now_ms: NOW, zone: 1440 })).toThrow(RangeError);
    expect(() => run({ now_ms: NOW, zone: -1440 })).toThrow(RangeError);
    expect(() => run({ now_ms: NOW, zone: 1.5 })).toThrow(RangeError);
    expect(run({ now_ms: NOW, zone: 1439 })).toEqual({ ok: true, tree: null });
    expect(() => bindOne(text('{/t:time}'), { t: 0 }, () => 2000)).toThrow(RangeError);
  });
});

describe('prototype pollution', () => {
  it('reads an own __proto__ member and leaves Object.prototype alone', () => {
    const record: unknown = JSON.parse('{"__proto__":{"polluted":"x"}}');
    expect(boundText(bindOne(text('{/__proto__/polluted}'), record))).toBe('x');
    expect(({} as { polluted?: string }).polluted).toBeUndefined();
  });

  it('does not find inherited members', () => {
    for (const pointer of ['/constructor', '/__proto__', '/toString', '/hasOwnProperty']) {
      expect(boundText(bindOne(text(pointer), {}))).toBe('');
    }
    expect(boundText(bindOne(text('/length'), { length: 0, a: 1 }))).toBe('0');
    expect(boundText(bindOne(text('/length'), ['a']))).toBe('');
  });
});

describe('item contexts', () => {
  it('resolves pointers against the item, and rejects outer data inside it', () => {
    const view = {
      node: 'list',
      item: { node: 'list', items: '/inner', item: text('{/n}|{/outer|none}') },
    };
    const result = bindOne(view, { outer: 'o', inner: [{ n: 1 }, { n: 2 }] });
    expect(result).toEqual({
      ok: true,
      tree: {
        node: 'list',
        paging: 'button',
        items: [
          {
            at: '/0',
            item: {
              node: 'list',
              paging: 'button',
              items: [
                { at: '/0/inner/0', item: { node: 'text', text: '1|none', tone: 'neutral' } },
                { at: '/0/inner/1', item: { node: 'text', text: '2|none', tone: 'neutral' } },
              ],
            },
          },
        ],
      },
    });
  });

  it('resolves outside every item against the first record', () => {
    const view = { node: 'stack', children: [text('/a')] };
    expect(bindView(view, [{ a: 'first' }, { a: 'second' }], { now_ms: NOW, zone: 0 })).toMatchObject({
      tree: { children: [{ text: 'first' }] },
    });
  });
});

describe('pointers', () => {
  const ok = (tokens: string[]): PointerParse => ({ ok: true, tokens });
  const no = (reason: string): PointerParse => ({ ok: false, reason });

  it('parses RFC 6901 pointers', () => {
    expect(parsePointer('')).toEqual(ok([]));
    expect(parsePointer('/')).toEqual(ok(['']));
    expect(parsePointer('/a/b')).toEqual(ok(['a', 'b']));
    expect(parsePointer('/a~1b/m~0n')).toEqual(ok(['a/b', 'm~n']));
    expect(parsePointer('/~01')).toEqual(ok(['~1']));
    expect(parsePointer('/a//b')).toEqual(ok(['a', '', 'b']));
  });

  it('gives each pointer reason verbatim', () => {
    expect(parsePointer('a')).toEqual(no("doesn't start with /"));
    expect(parsePointer('~0')).toEqual(no("doesn't start with /"));
    expect(parsePointer('/~')).toEqual(no("has a ~ that isn't ~0 or ~1"));
    expect(parsePointer('/a~2')).toEqual(no("has a ~ that isn't ~0 or ~1"));
  });

  it('formats tokens, and round-trips', () => {
    expect(formatPointer([])).toBe('');
    expect(formatPointer([''])).toBe('/');
    expect(formatPointer(['a', 'b'])).toBe('/a/b');
    expect(formatPointer(['a/b', 'm~n', '~1'])).toBe('/a~1b/m~0n/~01');
    for (const tokens of [[], [''], ['a/b'], ['~'], ['~0', '/~1'], ['0', 'x y']]) {
      expect(parsePointer(formatPointer(tokens))).toEqual(ok(tokens));
    }
  });

  it('resolves own members and array indexes only', () => {
    const root = { a: { b: [10, 20] }, 'x/y': 1, n: null, s: 'str' };
    expect(resolvePointer(root, '')).toBe(root);
    expect(resolvePointer(root, '/a/b/1')).toBe(20);
    expect(resolvePointer(root, '/x~1y')).toBe(1);
    for (const pointer of ['/a/b/2', '/a/b/-', '/a/b/01', '/a/b/length', '/n/x', '/s/0', '/s/length', '/zz']) {
      expect(resolvePointer(root, pointer)).toBeUndefined();
    }
    expect(resolvePointer(root, '/n')).toBeNull();
  });

  it('throws on a malformed pointer', () => {
    expect(() => resolvePointer({}, 'a')).toThrow();
    expect(() => resolvePointer({}, '/~')).toThrow();
  });
});

describe('bindings', () => {
  const reason = (text: string): string | null => {
    const parsed: BindingParse = parseBinding(text);
    return parsed.ok ? null : parsed.reason;
  };

  it('treats a binding that starts with / as one pointer', () => {
    expect(parseBinding('/a~1b')).toEqual({ ok: true, binding: { kind: 'pointer', tokens: ['a/b'] } });
    expect(parseBinding('/a\\{')).toEqual({ ok: true, binding: { kind: 'pointer', tokens: ['a\\{'] } });
    expect(reason('/a~')).toBe("has a ~ that isn't ~0 or ~1");
  });

  it('treats any other binding as a template, even an empty one', () => {
    expect(parseBinding('')).toEqual({ ok: true, binding: { kind: 'template', parts: [] } });
    expect(parseBinding('\\/x')).toEqual({
      ok: true,
      binding: { kind: 'template', parts: [{ kind: 'text', text: '/x' }] },
    });
  });

  it('parses substitutions', () => {
    const binding: Binding = {
      kind: 'template',
      parts: [
        { kind: 'text', text: 'a ' },
        { kind: 'sub', tokens: [], formatter: null, default: null },
        { kind: 'sub', tokens: ['x', 'jira:sprint'], formatter: { name: 'number', arg: '2' }, default: 'n|o' },
        { kind: 'sub', tokens: ['y'], formatter: null, default: '' },
        { kind: 'sub', tokens: ['z'], formatter: { name: 'join', arg: '' }, default: null },
        { kind: 'text', text: ' b' },
      ],
    };
    expect(parseBinding('a {}{/x/jira\\:sprint:number(2)|n\\|o}{/y|}{/z:join()} b')).toEqual({ ok: true, binding });
  });

  it('gives each template reason verbatim', () => {
    const cases: [string, string][] = [
      ['{/a', 'has a { with no }'],
      ['{/a|b', 'has a { with no }'],
      ['{/a:time', 'has a { with no }'],
      ['a}', 'has a } with no {'],
      ['{{', 'has a { inside a substitution'],
      ['{/a|{}', 'has a { inside a substitution'],
      ['a\\q', 'has a \\ that escapes nothing'],
      ['a\\', 'has a \\ that escapes nothing'],
      ['{/a\\q}', 'has a \\ that escapes nothing'],
      ['{a}', "has a pointer that doesn't start with /"],
      ['{/~}', "has a ~ that isn't ~0 or ~1"],
      ['{/a:constructor}', 'has an unknown formatter'],
      ['{/a:}', 'has an unknown formatter'],
      ['{/a:Time}', 'has an unknown formatter'],
      ['{/a:nope}', 'has an unknown formatter'],
      ['{/a:join(x}', 'has a formatter argument with no )'],
      ['{/a:time x}', 'has text after a formatter'],
      ['{/a:time(date)x}', 'has text after a formatter'],
      ['{/a:join(x)y}', 'has text after a formatter'],
      ['{/a:time(utc)}', 'time takes no argument but date'],
      ['{/a:relative(1)}', 'relative takes no argument'],
      ['{/a:number(7)}', 'number takes a digit from 0 to 6'],
      ['{/a:number()}', 'number takes a digit from 0 to 6'],
      ['{/a:number(12)}', 'number takes a digit from 0 to 6'],
      ['{/a:bytes(1)}', 'bytes takes no argument'],
      ['{/a:truncate}', 'truncate needs a length from 1 to 10000'],
      ['{/a:truncate()}', 'truncate needs a length from 1 to 10000'],
      ['{/a:truncate(0)}', 'truncate needs a length from 1 to 10000'],
      ['{/a:truncate(01)}', 'truncate needs a length from 1 to 10000'],
      ['{/a:truncate(10001)}', 'truncate needs a length from 1 to 10000'],
      ['{/a:truncate(x)}', 'truncate needs a length from 1 to 10000'],
    ];
    for (const [input, expected] of cases) expect({ input, reason: reason(input) }).toEqual({ input, reason: expected });
  });

  it('accepts the arguments at their limits', () => {
    for (const input of [
      '{/a:truncate(1)}', '{/a:truncate(10000)}', '{/a:number(0)}', '{/a:number(6)}', '{/a:time(date)}',
      '{/a:join(\\))}', '{/a:relative}', '{/a:bytes|x}', '{/a:join( · )|none}',
    ]) {
      expect({ input, reason: reason(input) }).toEqual({ input, reason: null });
    }
  });
});

describe('errors', () => {
  it('shows the view and the result, with the pointer when there is one', () => {
    expect(errorText({ at: 'view', pointer: '', message: 'must be a node object' })).toBe(
      'the view must be a node object',
    );
    expect(errorText({ at: 'view', pointer: '/children/0/value', message: 'must be a string' })).toBe(
      'the view at /children/0/value must be a string',
    );
    expect(errorText({ at: 'result', pointer: '/0/comments', message: 'must be a list' })).toBe(
      'the result at /0/comments must be a list',
    );
    expect(errorText({ at: 'result', pointer: '', message: 'must be a list' })).toBe('the result must be a list');
  });
});

describe('exported types', () => {
  it('has every type the view check builds on', () => {
    const tone: Tone = 'muted';
    const paging: Paging = 'infinite';
    const format: TimeFormat = 'datetime';
    const formatter: Formatter = { name: 'time', arg: null };
    const part: TemplatePart = { kind: 'sub', tokens: [], formatter, default: null };
    const binding: Binding = { kind: 'template', parts: [part] };
    const action: BoundAction = { type: 'refresh' };
    const visibility: BoundVisibility = { do: [action], threshold: 1, dwell_ms: 0 };
    const on: BoundOn = { click: [action], appear: visibility };
    const leaf: BoundNode = { node: 'text', text: '', tone };
    const item: BoundItem = { at: '/0', item: leaf, on };
    const column: BoundColumn = { label: '', filter: false };
    const row: BoundRow = { at: '/0', cells: [leaf], on };
    const error: ViewError = { at: 'view', pointer: '', message: '' };
    const result: BindResult = { ok: false, errors: [error] };
    const inputs: BindInputs = { now_ms: 0, zone: (ms: number): number => ms * 0 };
    expect([paging, format, binding, item, column, row, result, inputs]).toHaveLength(8);
  });
});
