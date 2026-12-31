// @vitest-environment node
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { resolvePointer } from '../../../src/renderers/view/binder';
import type { BoundNode, ViewError } from '../../../src/renderers/view/binder';
import { validateBoundInputs, validateView } from '../../../src/renderers/view/validate';

const checkDir = resolve(import.meta.dirname, '../../fixtures/view-check');
const binderDir = resolve(import.meta.dirname, '../../fixtures/binder');
const kindsDir = resolve(import.meta.dirname, '../../../../../crates/combined/src/core/kinds');

interface CheckFixture {
  name: string;
  description?: string;
  view: unknown;
  errors: ViewError[];
}

function readJson(path: string): unknown {
  return JSON.parse(readFileSync(path, 'utf8'));
}

function jsonFiles(dir: string): string[] {
  return readdirSync(dir)
    .filter((file) => file.endsWith('.json'))
    .sort();
}

const fixtures = jsonFiles(checkDir).map((file) => ({
  stem: file.slice(0, -'.json'.length),
  fixture: readJson(join(checkDir, file)) as CheckFixture,
}));

function err(pointer: string, message: string): ViewError {
  return { at: 'view', pointer, message };
}

const TONE = 'must be a tone: neutral, info, success, warning, danger or muted';
const LEAF = { node: 'text', value: '/t' };

function messages(view: unknown): string[] {
  return validateView(view).map((e) => e.message);
}

describe('bound renderer inputs', () => {
  const tooLarge = 'Markdown: The source is larger than 204,800 bytes.';

  it('accepts Markdown at exactly 204,800 UTF-8 bytes', () => {
    expect(validateBoundInputs({ node: 'markdown', text: 'é'.repeat(102_400) })).toBeNull();
  });

  it.each([
    ['ASCII', '', 0],
    ['three-byte character', '界', 3],
    ['surrogate pair', '😀', 4],
    ['lone high surrogate', '\ud800', 3],
    ['lone low surrogate', '\udc00', 3],
  ])('checks the cap and one byte over with %s', (_name, suffix, bytes) => {
    const text = 'x'.repeat(204_800 - bytes) + suffix;
    expect(validateBoundInputs({ node: 'markdown', text })).toBeNull();
    expect(validateBoundInputs({ node: 'markdown', text: 'x' + text })).toEqual({
      pointer: '/text', message: tooLarge,
    });
  });

  it('stops at the first failing bound item and points to its text, not the source record', () => {
    const oversized: BoundNode = { node: 'markdown', text: 'x'.repeat(204_801) };
    const tree: BoundNode = {
      node: 'list',
      paging: 'button',
      items: [
        { at: '/0/notes~1drafts/0', item: { node: 'markdown', text: '' } },
        { at: '/0/notes~1drafts/1', item: oversized },
        { at: '/0/notes~1drafts/2', item: oversized },
      ],
    };
    const error = validateBoundInputs(tree);
    expect(error).toEqual({ pointer: '/items/1/item/text', message: tooLarge });
    expect(resolvePointer(tree, error!.pointer)).toBe(oversized.text);
  });

  it('passes null and ignores large inputs that are not Markdown source', () => {
    const text = 'x'.repeat(204_801);
    expect(validateBoundInputs(null)).toBeNull();
    expect(validateBoundInputs({ node: 'stack', children: [
      { node: 'text', text, tone: 'neutral' },
      { node: 'diff', patch: text },
      { node: 'markdown', text: '', tooltip: text },
    ] })).toBeNull();
  });
});

describe('view-check fixtures', () => {
  it('has the inventory', () => {
    const stems = fixtures.map((f) => f.stem);
    expect(stems.length).toBeGreaterThanOrEqual(19);
    for (const stem of [
      'empty-view',
      'reserved-timer-gesture',
      'items-required-in-item-template',
      'valid-tooltip',
      'diff-valid',
      'diff-invalid-members',
      'diff-invalid-placement',
      'valid-related-links',
      'invalid-related-links',
    ]) {
      expect(stems).toContain(stem);
    }
  });

  it.each(fixtures)(
    '$stem: name matches and the check gives the listed errors',
    ({ stem, fixture }) => {
      expect(fixture.name).toBe(stem);
      expect(validateView(fixture.view)).toEqual(fixture.errors);
    },
  );

  it.each(fixtures)('$stem: every error is at a pointer into the view', ({ fixture }) => {
    for (const e of fixture.errors) {
      expect(e.at).toBe('view');
      expect(e.pointer === '' || e.pointer.startsWith('/')).toBe(true);
      expect(e.pointer === '' || resolvePointer(fixture.view, e.pointer) !== undefined).toBe(true);
    }
  });
});

describe('accepts', () => {
  it.each(fixtures.filter((f) => f.stem.startsWith('valid-') || f.stem === 'empty-view'))(
    '$stem',
    ({ fixture }) => {
      expect(validateView(fixture.view)).toEqual([]);
    },
  );

  it('passes the view of every binder fixture', () => {
    const files = jsonFiles(binderDir);
    expect(files.length).toBeGreaterThanOrEqual(25);
    for (const file of files) {
      const fixture = readJson(join(binderDir, file)) as { view: unknown };
      expect({ file, errors: validateView(fixture.view) }).toEqual({ file, errors: [] });
    }
  });

  it('passes the view of every built-in kind', () => {
    const files = jsonFiles(kindsDir);
    expect(files.length).toBeGreaterThanOrEqual(2);
    for (const file of files) {
      const kind = readJson(join(kindsDir, file)) as { view: unknown };
      expect({ file, errors: validateView(kind.view) }).toEqual({ file, errors: [] });
    }
  });

  it('passes a top-level list without items', () => {
    expect(validateView({ node: 'list', item: LEAF })).toEqual([]);
  });

  it('refuses {} below the root', () => {
    expect(validateView({ node: 'stack', children: [{}] })).toEqual([
      err('/children/0', 'needs node'),
    ]);
  });

  it('never throws on other JSON', () => {
    for (const view of [
      null,
      5,
      'x',
      true,
      [],
      [{}],
      { node: null },
      { node: 'stack', children: null },
    ]) {
      expect(Array.isArray(validateView(view))).toBe(true);
    }
  });
});

describe('error classes', () => {
  const classes: Array<[string, unknown, ViewError[]]> = [
    ['wrong type', { node: 'text', value: 5 }, [err('/value', 'must be a string')]],
    ['missing member', { node: 'text' }, [err('', 'needs value')]],
    ['unknown node', { node: 'nope' }, [err('/node', 'names no node the view language has')]],
    [
      'unsupported node',
      { node: 'stack', children: [{ node: 'chart' }] },
      [err('/children/0/node', "names chart, which isn't supported yet")],
    ],
    [
      'node out of place',
      { node: 'stack', children: [{ node: 'empty', text: 'x' }] },
      [err('/children/0/node', 'names empty, which goes only in an empty member')],
    ],
    [
      'unknown member',
      { node: 'text', value: '/t', x: 1 },
      [err('/x', "isn't a member of a text node")],
    ],
    [
      'unknown trigger',
      { ...LEAF, on: { hover: [{ type: 'refresh' }] } },
      [err('/on/hover', "isn't a trigger")],
    ],
    [
      'bad key name',
      { ...LEAF, on: { key: { enter: [{ type: 'refresh' }] } } },
      [err('/on/key/enter', "isn't a key name")],
    ],
    [
      'unknown action',
      { ...LEAF, on: { click: [{ type: 'zap' }] } },
      [err('/on/click/0/type', 'names no action the view language has')],
    ],
    [
      'reserved member',
      { node: 'stack', children: [], animate: {} },
      [err('/animate', 'is reserved for animations (V9, issue 248)')],
    ],
    [
      'missing emit payload and non-plugin topic',
      { ...LEAF, on: { click: [{ type: 'emit', topic: 't' }] } },
      [
        err('/on/click/0', 'needs payload'),
        err('/on/click/0/topic', 'must be a literal plugin/<plugin>/<name> topic'),
      ],
    ],
    [
      'gesture-only action',
      { ...LEAF, on: { appear: { do: [{ type: 'copy', value: '/t' }] } } },
      [err('/on/appear/do/0', "names copy, which needs a user gesture, and appear isn't one")],
    ],
    [
      'bad binding',
      { node: 'text', value: '{/t' },
      [err('/value', "isn't a valid template: has a { with no }")],
    ],
  ];

  it('has the 13 classes of the SPEC table', () => {
    expect(classes).toHaveLength(13);
  });

  it.each(classes)('%s', (_name, view, errors) => {
    expect(validateView(view)).toEqual(errors);
  });

  it('reports a node out of place for a piece and an empty member', () => {
    expect(
      validateView({
        node: 'fields',
        fields: [{ label: 'L', value: { node: 'stack', children: [] } }],
        empty: LEAF,
      }),
    ).toEqual([
      err('/empty/node', 'names text; an empty member holds an empty node'),
      err(
        '/fields/0/value/node',
        "names stack, which isn't a piece (text, badge, chips, time or link)",
      ),
    ]);
  });

  it('reports every error, not the first', () => {
    expect(
      validateView({ node: 'stack', children: [{ node: 'x' }, { node: 'y' }], z: 1 }),
    ).toHaveLength(3);
  });
});

describe('items in an item template', () => {
  const list = (extra: object = {}) => ({ node: 'list', item: LEAF, ...extra });

  it.each([
    ['directly in a list item', { ...list({ items: '/a' }), item: list() }, '/item'],
    [
      'in a stack in a list item',
      { ...list({ items: '/a' }), item: { node: 'stack', children: [list()] } },
      '/item/children/0',
    ],
    [
      'in the item of a nested list that has items',
      { ...list({ items: '/a' }), item: { ...list({ items: '/b' }), item: list() } },
      '/item/item',
    ],
    [
      'a table in a list item',
      { ...list({ items: '/a' }), item: { node: 'table', columns: [] } },
      '/item',
    ],
  ])('needs items %s', (_name, view, pointer) => {
    expect(validateView(view)).toEqual([err(pointer, 'needs items')]);
  });

  it('gives a collection in a cell the piece error, not needs items', () => {
    expect(validateView({ node: 'table', columns: [{ label: 'L', cell: list() }] })).toEqual([
      err(
        '/columns/0/cell/node',
        "names list, which isn't a piece (text, badge, chips, time or link)",
      ),
    ]);
  });
});

describe('visibility', () => {
  const appear = (extra: object) => ({
    ...LEAF,
    on: { appear: { do: [{ type: 'refresh' }], ...extra } },
  });

  it.each([
    {},
    { threshold: 0 },
    { threshold: 1 },
    { dwell_ms: 0 },
    { dwell_ms: 60000 },
    { threshold: 0.5, dwell_ms: 10 },
  ])('accepts %j', (extra) => {
    expect(validateView(appear(extra))).toEqual([]);
  });

  it.each([
    [{ threshold: -0.01 }, '/threshold', 'must be a number from 0 to 1'],
    [{ threshold: 1.01 }, '/threshold', 'must be a number from 0 to 1'],
    [{ threshold: '0.5' }, '/threshold', 'must be a number from 0 to 1'],
    [{ dwell_ms: -1 }, '/dwell_ms', 'must be an integer from 0 to 60000'],
    [{ dwell_ms: 1.5 }, '/dwell_ms', 'must be an integer from 0 to 60000'],
    [{ dwell_ms: 60001 }, '/dwell_ms', 'must be an integer from 0 to 60000'],
    [{ dwell_ms: '10' }, '/dwell_ms', 'must be an integer from 0 to 60000'],
    [{ other: 1 }, '/other', "isn't a member of a visibility trigger"],
  ])('rejects %j', (extra, pointer, message) => {
    expect(validateView(appear(extra))).toEqual([err('/on/appear' + pointer, message)]);
  });

  it('needs do', () => {
    expect(validateView({ ...LEAF, on: { disappear: { threshold: 1 } } })).toEqual([
      err('/on/disappear', 'needs do'),
    ]);
  });

  it('refuses a non-finite threshold', () => {
    expect(validateView(appear({ threshold: Infinity }))).toHaveLength(1);
  });
});

describe('gesture-only matrix', () => {
  const ACTIONS: Record<string, object> = {
    select: { type: 'select', value: '/x' },
    open_url: { type: 'open_url', url: '/x' },
    copy: { type: 'copy', value: '/x' },
    set_state: { type: 'set_state', key: 'k', value: 'v' },
    refresh: { type: 'refresh' },
    emit: { type: 'emit', topic: 'plugin/choices/chosen', payload: {} },
  };
  const GESTURE_ONLY = ['select', 'open_url', 'copy', 'emit'];
  const TRIGGERS: Record<string, (action: object) => object> = {
    click: (a) => ({ on: { click: [a] } }),
    double_click: (a) => ({ on: { double_click: [a] } }),
    context_menu: (a) => ({ on: { context_menu: [a] } }),
    key: (a) => ({ on: { key: { Enter: [a] } } }),
    appear: (a) => ({ on: { appear: { do: [a] } } }),
    disappear: (a) => ({ on: { disappear: { do: [a] } } }),
    timer: (a) => ({ timer: { every_ms: 1000, do: a } }),
    countdown: (a) => ({ countdown: { until: '/due', then: [a] } }),
  };

  function expected(action: string, trigger: string): string[] {
    const gesture = `names ${action}, which needs a user gesture, and ${trigger} isn't one`;
    const gestureOnly = GESTURE_ONLY.includes(action);
    if (trigger === 'timer' || trigger === 'countdown') {
      const reservedMember = `is reserved for ${trigger}s (V8, issue 247)`;
      return gestureOnly ? [reservedMember, gesture] : [reservedMember];
    }
    const out: string[] = [];
    if (gestureOnly && (trigger === 'appear' || trigger === 'disappear')) out.push(gesture);
    return out;
  }

  const rows = Object.keys(ACTIONS).flatMap((action) =>
    Object.keys(TRIGGERS).map((trigger) => [action, trigger] as const),
  );

  it.each(rows)('%s under %s', (action, trigger) => {
    const build = TRIGGERS[trigger];
    const body = ACTIONS[action];
    if (build === undefined || body === undefined) throw new Error('bad matrix row');
    const view = { ...LEAF, ...build(body) };
    expect(messages(view)).toEqual(expected(action, trigger));
  });

  it('reports the gesture error at the action, and the reserved error first', () => {
    const view = { ...LEAF, timer: { do: [{ type: 'refresh' }, ACTIONS.copy] } };
    expect(validateView(view)).toEqual([
      err('/timer', 'is reserved for timers (V8, issue 247)'),
      err('/timer/do/1', "names copy, which needs a user gesture, and timer isn't one"),
    ]);
  });
});

describe('reserved', () => {
  it.each([
    ['timer', { every_ms: 1000 }, 'timers (V8, issue 247)'],
    ['countdown', { until: '/due' }, 'countdowns (V8, issue 247)'],
  ])('refuses the member %s and ignores its content', (member, content, what) => {
    expect(validateView({ ...LEAF, [member]: content })).toEqual([
      err('/' + member, `is reserved for ${what}`),
    ]);
  });

  it('refuses a reserved member on a nested node', () => {
    expect(validateView({ node: 'stack', children: [{ ...LEAF, timer: {} }] })).toEqual([
      err('/children/0/timer', 'is reserved for timers (V8, issue 247)'),
    ]);
  });
});

describe('animate', () => {
  const MARK = { change: 'highlight' };
  const PIECES = [
    { node: 'text', value: '/t' },
    { node: 'badge', value: '/t' },
    { node: 'chips', value: '/t' },
    { node: 'time', value: '/t' },
    { node: 'link', label: '/t', url: '/u' },
  ];

  it('marks a change on each of the pieces, wherever a piece may stand', () => {
    for (const piece of PIECES) {
      const marked = { ...piece, animate: MARK };
      expect(validateView(marked)).toEqual([]);
      expect(validateView({ node: 'table', columns: [{ label: 'A', cell: marked }] })).toEqual([]);
      expect(validateView({ node: 'list', item: { node: 'row', children: [marked] } })).toEqual([]);
      expect(validateView({ node: 'fields', fields: [{ label: 'A', value: marked }] })).toEqual([]);
    }
  });

  it.each([
    {}, { enter: 'fade' }, { change: 'fade' }, { change: 'highlight', enter: 'fade' }, { highlight: true },
    { change: ['highlight'] }, 'highlight', true, null, [MARK],
  ])('refuses %j on a piece, naming the issue', (animate) => {
    expect(validateView({ ...PIECES[0], animate })).toEqual([
      err('/animate', 'must be { "change": "highlight" }: the others are reserved for animations (V9, issue 248)'),
    ]);
  });

  it.each([
    { node: 'stack', children: [] },
    { node: 'row', children: [] },
    { node: 'section', title: 'A', children: [] },
    { node: 'list', item: PIECES[0] },
    { node: 'table', columns: [] },
    { node: 'fields', fields: [] },
    { node: 'markdown', value: '/t' },
  ])('is still reserved around the value: $node', (node) => {
    expect(validateView({ ...node, animate: MARK })).toEqual([
      err('/animate', 'is reserved for animations (V9, issue 248)'),
    ]);
  });
});

describe('emit definition', () => {
  const emit = { type: 'emit', topic: 'plugin/a-1/choice._-7', payload: {} };
  const view = (action: object) => ({ ...LEAF, on: { click: [action] } });

  it.each(['', '/a~1b~0c/0', { nested: ['{/title}', true, null, 7] }])('accepts payload %j', (payload) => {
    expect(validateView(view({ ...emit, payload }))).toEqual([]);
  });

  it.each(['group/choices/chosen', 'agent/chosen', 'plugin/choices/*', 'plugin/choices/{/topic}',
    '/topic', 'plugin/Choices/chosen', 'plugin/choices/chosen\n', 'plugin/choices/a/b',
    `plugin/${'a'.repeat(33)}/chosen`, `plugin/choices/${'a'.repeat(65)}`,
  ])('refuses the nonliteral or invalid topic %j', (topic) => {
    expect(validateView(view({ ...emit, topic }))).toEqual([
      err('/on/click/0/topic', 'must be a literal plugin/<plugin>/<name> topic'),
    ]);
  });

  it.each([[], null, true, 7, { text: 'é'.repeat(8192) }].map((payload) => ({ payload })))(
    'refuses a nonobject or oversize literal payload', ({ payload }) => {
      expect(validateView(view({ ...emit, payload }))).toEqual([
        err('/on/click/0/payload', 'must be a JSON object within 16384 bytes and 32 levels, or a pointer'),
      ]);
    },
  );

  it('requires a pointer, not a template, and disallows extra arguments including an authority claim', () => {
    expect(validateView(view({ ...emit, payload: '{/record}', trustedInput: true }))).toEqual([
      err('/on/click/0/payload', "isn't a valid pointer: doesn't start with /"),
      err('/on/click/0/trustedInput', "isn't a member of an emit action"),
    ]);
  });
});

describe('data only', () => {
  it('does not admit a related link through generic click or key actions', () => {
    expect(validateView({ ...LEAF, on: {
      click: [{ type: 'related_ref' }],
      key: { Enter: [{ type: 'related_ref' }] },
    } })).toEqual([
      err('/on/click/0/type', 'names no action the view language has'),
      err('/on/key/Enter/0/type', 'names no action the view language has'),
    ]);
  });

  it('validates select with any pointer and no kind, and set_state', () => {
    const view = {
      ...LEAF,
      on: {
        click: [
          { type: 'select', value: '/anything/at/all' },
          { type: 'select', value: '' },
          { type: 'set_state', key: 'open_row', value: '{/id}' },
        ],
      },
    };
    expect(validateView(view)).toEqual([]);
  });
});

describe('own names only', () => {
  it('never takes constructor or __proto__ for a name', () => {
    const view = JSON.parse(
      '{"node":"stack","children":[{"node":"constructor"},{"node":"text","value":"/t","__proto__":1}]}',
    );
    expect(validateView(view)).toEqual([
      err('/children/0/node', 'names no node the view language has'),
      err('/children/1/__proto__', "isn't a member of a text node"),
    ]);
    expect(({} as { polluted?: unknown }).polluted).toBeUndefined();
  });
});

describe('the empty member name', () => {
  const X = { node: 'text', value: '/x' };

  it.each([
    ['column', { node: 'table', columns: [{ label: 'X', cell: X, '': true }] }, '/columns/0/'],
    ['field', { node: 'fields', fields: [{ label: 'X', value: X, '': true }] }, '/fields/0/'],
  ])('refuses "" in a %s, at its own pointer', (row, view, pointer) => {
    expect(resolvePointer(view, pointer)).toBe(true);
    expect(validateView(view)).toEqual([err(pointer, `isn't a member of a ${row}`)]);
  });
});
