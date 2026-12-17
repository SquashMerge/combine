import { describe, expect, it, vi } from 'vitest';
import { parseDecimalU64 } from '../../src/model/ids';
import type { ResultAnnouncement } from '../../src/model/panels';
import { matchesViewEmitOffer } from '../../src/panels/dataPanelMachine';
import { createViewActionDispatcher } from '../../src/panels/viewActionDispatcher';
import type { ViewActionContext } from '../../src/panels/viewActionDispatcher';
import { bindView } from '../../src/renderers/view/binder';
import { normalizeViewKey } from '../../src/renderers/view/viewInteraction';
import type { SelectionValue, ViewTrigger } from '../../src/renderers/view/viewInteraction';

type Effect =
  | ['open_url', string]
  | ['copy', string]
  | ['select', SelectionValue | null]
  | ['set_state', string, string, ViewTrigger]
  | ['refresh', ViewTrigger];

const url = 'https://example.invalid/';
const ref = { id: '42' };
const copy = { type: 'copy', value: '' };
const select = { type: 'select', value: '/0/ref' };
const refresh = { type: 'refresh' };
const emit = { type: 'emit', topic: 'plugin/choices/chosen', payload: { id: 7, valid: true } };
const state = { type: 'set_state', key: 'active_tab', value: '{literal}' };
const escape = { kind: 'key', key: 'Escape' } as const;

function recordEffects(records: readonly unknown[] = [{ ref }]) {
  const effects: Effect[] = [];
  const context: ViewActionContext = {
    records,
    openUrl: async (value) => { effects.push(['open_url', value]); },
    copy: (value) => { effects.push(['copy', value]); },
    selection: {
      key: 'selected_item',
      intake(value) {
        effects.push(['select', value]);
        return 'accepted';
      },
    },
    setState: (key, value, trigger) => { effects.push(['set_state', key, value, trigger]); },
    refresh: (trigger) => { effects.push(['refresh', trigger]); },
  };
  return { context, effects, dispatcher: createViewActionDispatcher(() => context) };
}

const triggers = {
  click: { kind: 'click' },
  double_click: { kind: 'double_click' },
  context_menu: { kind: 'context_menu' },
  key: { kind: 'key', key: 'Ctrl+Alt+Shift+Meta+F12' },
  appear: { kind: 'appear' },
  disappear: { kind: 'disappear' },
  timer: { kind: 'timer' },
  countdown: { kind: 'countdown' },
  refresh: { kind: 'refresh' },
} as const satisfies { [K in ViewTrigger['kind']]: ViewTrigger & { kind: K } };

type ActionCase = { action: { type: string; [member: string]: unknown } } & (
  | { allowed: ViewTrigger['kind'][]; effect: (trigger: ViewTrigger) => Effect }
  | { allowed?: never; effect?: never }
);

const actionCases: ActionCase[] = [
  {
    action: { type: 'open_url', url },
    allowed: ['click', 'double_click', 'context_menu', 'key'],
    effect: () => ['open_url', url],
  },
  {
    action: copy,
    allowed: ['click', 'double_click', 'context_menu', 'key'],
    effect: () => ['copy', ''],
  },
  {
    action: select,
    allowed: ['click', 'double_click', 'context_menu', 'key'],
    effect: () => ['select', ref],
  },
  {
    action: state,
    allowed: ['click', 'double_click', 'context_menu', 'key', 'appear', 'disappear', 'timer', 'countdown', 'refresh'],
    effect: (trigger) => ['set_state', 'active_tab', '{literal}', trigger],
  },
  {
    action: refresh,
    allowed: ['click', 'double_click', 'context_menu', 'key', 'appear', 'disappear', 'timer', 'countdown', 'refresh'],
    effect: (trigger) => ['refresh', trigger],
  },
  {
    action: emit,
  },
];

const actionTriggerCases = actionCases.flatMap(({ action, allowed, effect }) =>
  Object.values(triggers).map((trigger) => {
    const expected = allowed?.includes(trigger.kind) ? [effect(trigger)] : [];
    const name = `${expected.length > 0 ? 'runs' : 'refuses'} ${action.type} from ${trigger.kind}`;
    return { name, trigger, action, expected };
  }),
);

describe('createViewActionDispatcher', () => {
  it.each(actionTriggerCases)('$name', ({ trigger, action, expected }) => {
    const { dispatcher, effects } = recordEffects();
    dispatcher.dispatch(trigger, [action]);
    expect(effects).toEqual(expected);
  });

  it.each([triggers.click, triggers.double_click, triggers.context_menu, triggers.key])(
    'allows an internally qualified $kind only with the committed plugin View sink', (trigger) => {
      const { context, dispatcher } = recordEffects();
      const pluginEmit = vi.fn();
      dispatcher.dispatch(trigger, [emit], true);
      context.pluginEmit = pluginEmit;
      dispatcher.dispatch(trigger, [emit]);
      dispatcher.dispatch(trigger, [{ ...emit, trustedInput: true }]);
      expect(pluginEmit).not.toHaveBeenCalled();
      dispatcher.dispatch(trigger, [emit], true);
      expect(pluginEmit).toHaveBeenCalledExactlyOnceWith(emit.topic, '{"id":7,"valid":true}');
    },
  );

  it('refuses even an internal qualification on automatic triggers', () => {
    const { context, dispatcher } = recordEffects();
    context.pluginEmit = vi.fn();
    for (const trigger of [triggers.appear, triggers.disappear, triggers.timer, triggers.countdown, triggers.refresh]) {
      dispatcher.dispatch(trigger, [emit], true);
    }
    expect(context.pluginEmit).not.toHaveBeenCalled();
  });

  it('refuses group-local topics, unbound pointers and non-JSON payloads alongside an admitted emit', () => {
    const { context, dispatcher } = recordEffects();
    const pluginEmit = vi.fn();
    context.pluginEmit = pluginEmit;
    dispatcher.dispatch(triggers.click, [
      { ...emit, topic: 'group/choices/chosen' },
      { ...emit, payload: '/choice' },
      { ...emit, payload: { value: Infinity } },
      { ...emit, payload: { text: '雪'.repeat(5462) } },
      { ...emit, payload: new Date(0) },
      emit,
    ], true);
    expect(pluginEmit).toHaveBeenCalledExactlyOnceWith(emit.topic, '{"id":7,"valid":true}');
  });

  it.each([
    ['null', null],
    ['trigger name alone', 'click'],
    ['array with kind', Object.assign([], { kind: 'click' })],
    ['inherited kind', Object.create({ kind: 'click' })],
    ['accessor kind', { get kind() { return 'click'; } }],
    ['unknown kind', { kind: 'keydown', key: 'Enter' }],
    ['gesture flag on an automatic trigger', { kind: 'appear', gesture: true }],
    ['key on a pointer trigger', { kind: 'context_menu', key: 'Enter' }],
    ['missing key', { kind: 'key' }],
    ['inherited key', Object.assign(Object.create({ key: 'Enter' }), { kind: 'key' })],
    ['non-string key', { kind: 'key', key: 13 }],
    ['uppercase letter', { kind: 'key', key: 'Ctrl+C' }],
    ['out-of-order modifiers', { kind: 'key', key: 'Shift+Ctrl+c' }],
    ['out-of-range function key', { kind: 'key', key: 'F13' }],
  ])('refuses all actions with a malformed trigger (%s)', (_name, trigger) => {
    const { dispatcher, effects } = recordEffects();
    dispatcher.dispatch(trigger as ViewTrigger, [copy, refresh]);
    expect(effects).toEqual([]);
  });

  it('accepts lists of up to eight entries and refuses a whole list outside the bounds', () => {
    const { context, effects } = recordEffects();
    const readContext = vi.fn(() => context);
    const dispatcher = createViewActionDispatcher(readContext);
    const actions = Array.from({ length: 8 }, (_, index) => ({ type: 'copy', value: String(index) }));

    dispatcher.dispatch(triggers.click, copy);
    dispatcher.dispatch(triggers.click, []);
    dispatcher.dispatch(triggers.click, [...actions, null]);
    expect(readContext).not.toHaveBeenCalled();
    expect(effects).toEqual([]);

    dispatcher.dispatch(triggers.click, actions);
    expect(readContext).toHaveBeenCalledTimes(1);
    expect(effects).toEqual(actions.map((action) => ['copy', action.value]));
  });

  it.each([
    ['non-object', null],
    ['array with a type', Object.assign([], refresh)],
    ['inherited type', Object.create(refresh)],
    ['non-string type', { type: 1 }],
    ['unknown type', { type: 'constructor' }],
    ['inherited argument', Object.assign(Object.create({ value: 'inherited' }), { type: 'copy' })],
    ['missing argument', { type: 'copy' }],
    ['extra argument', { ...refresh, value: '' }],
    ['hidden extra argument', Object.defineProperty({ ...refresh }, 'value', { value: '' })],
    ['symbol member', { ...refresh, [Symbol()]: true }],
    ['non-string copy', { ...copy, value: { text: '' } }],
    ['non-string URL', { type: 'open_url', url: new String(url) }],
    ['non-string pointer', { ...select, value: ['0', 'ref'] }],
    ['invalid state key', { ...state, key: 'active-tab' }],
    ['state key over 64 characters', { ...state, key: 'a'.repeat(65) }],
    ['non-string state value', { ...state, value: true }],
    ['throwing member', { type: 'copy', get value() { throw new Error('bad value'); } }],
  ])('skips a malformed or unknown action (%s) without losing valid siblings', (_name, bad) => {
    const { dispatcher, effects } = recordEffects();
    dispatcher.dispatch(triggers.context_menu, [copy, bad, refresh]);
    expect(effects).toEqual([['copy', ''], ['refresh', triggers.context_menu]]);
  });

  it('does not dispatch an inherited array entry', () => {
    const { dispatcher, effects } = recordEffects();
    const actions = new Array<unknown>(2);
    actions[1] = copy;
    Object.setPrototypeOf(actions, Object.assign(Object.create(Array.prototype), { 0: refresh }));
    dispatcher.dispatch(triggers.click, actions);
    expect(effects).toEqual([['copy', '']]);
  });

  it('passes URL strings unchanged to the authoritative host validator', () => {
    const { dispatcher, effects } = recordEffects();
    const inputs = ['HTTPS://EXAMPLE.INVALID:443/a%2Fb', ' https://example.invalid/\t', ''];
    dispatcher.dispatch(triggers.key, inputs.map((value) => ({ type: 'open_url', url: value })));
    expect(effects).toEqual(inputs.map((value) => ['open_url', value]));
  });

  it('passes literal state values and exact provenance to the view-local state sink', () => {
    const { dispatcher, effects } = recordEffects();
    const key = 'a'.repeat(64);
    dispatcher.dispatch(triggers.disappear, [{ ...state, key, value: '' }]);
    expect(effects).toEqual([['set_state', key, '', triggers.disappear]]);
    const [effect] = effects;
    expect(effect?.[0] === 'set_state' && effect[3]).toBe(triggers.disappear);
  });

  it.each([triggers.appear, triggers.disappear])('permits only local state and refresh in a mixed $kind list', (trigger) => {
    const { dispatcher, effects } = recordEffects();
    dispatcher.dispatch(trigger, [
      { type: 'open_url', url }, copy, select, state, { type: 'emit', topic: 'example', payload: {} }, refresh,
    ]);
    expect(effects).toEqual([['set_state', 'active_tab', '{literal}', trigger], ['refresh', trigger]]);
  });

  it('does not transfer gesture authority to a refresh follow-on, even during the callback', () => {
    const { context, dispatcher, effects } = recordEffects();
    const onRefresh = context.refresh;
    context.refresh = (trigger) => {
      onRefresh?.(trigger);
      if (trigger.kind === 'click') {
        dispatcher.dispatch(triggers.refresh, [{ type: 'open_url', url }, copy, select, state, refresh]);
      }
    };

    dispatcher.dispatch(triggers.click, [refresh]);
    expect(effects).toEqual([
      ['refresh', triggers.click],
      ['set_state', 'active_tab', '{literal}', triggers.refresh],
      ['refresh', triggers.refresh],
    ]);
    expect(effects[0]?.[1]).toBe(triggers.click);
    expect(effects[2]?.[1]).toBe(triggers.refresh);
  });

  it('resolves the result-relative pointer produced by the binder and submits the original value', () => {
    const records = [{ children: [{ 'part/a~b': ref }] }];
    const { dispatcher, effects } = recordEffects(records);
    const result = bindView({
      node: 'list',
      items: '/children',
      item: { node: 'text', value: 'item' },
      on: { click: [{ type: 'select', value: '/part~1a~0b' }] },
    }, records, { now_ms: 0, zone: 0 });
    const tree = result.ok ? result.tree : null;
    if (tree?.node !== 'list') throw new Error('expected a bound list');
    const actions = tree.items[0]?.on?.click;
    expect(actions).toEqual([{ type: 'select', value: '/0/children/0/part~1a~0b' }]);

    dispatcher.dispatch(triggers.click, actions);
    expect(effects).toEqual([['select', ref]]);
    expect(effects[0]?.[1]).toBe(ref);
  });

  it('passes false, zero and empty text, but never clears for null, absent or invalid pointers', () => {
    const row = Object.assign(Object.create({ inherited: ref }), {
      flag: false, zero: 0, text: '', nil: null,
    });
    const { dispatcher, effects } = recordEffects([row]);
    const pointers = [
      '/0/flag', '/0/zero', '/0/text', '/0/nil', '/0/missing', '/0/inherited', '/00/zero', '/0/bad~2',
    ];
    dispatcher.dispatch(triggers.click, pointers.map((value) => ({ type: 'select', value })));
    expect(effects).toEqual([['select', false], ['select', 0], ['select', '']]);
  });

  it('reads the revealed context once per request and refuses actions when it is inactive', () => {
    const { context, effects } = recordEffects();
    let revealed: ViewActionContext | null = context;
    const readContext = vi.fn(() => revealed);
    const dispatcher = createViewActionDispatcher(readContext);
    context.copy = () => { revealed = null; };

    dispatcher.dispatch(triggers.click, [copy, select]);
    expect(effects).toEqual([['select', ref]]);
    expect(readContext).toHaveBeenCalledTimes(1);

    dispatcher.dispatch(triggers.click, [{ type: 'open_url', url }, copy, select, state, refresh]);
    dispatcher.clearSelection(escape);
    expect(effects).toEqual([['select', ref]]);
    expect(readContext).toHaveBeenCalledTimes(3);
  });

  it('does nothing without optional ports', () => {
    const dispatcher = createViewActionDispatcher(() => ({ records: [{ ref }] }));
    expect(() => {
      dispatcher.dispatch(triggers.click, [{ type: 'open_url', url }, copy, select, state, refresh]);
      dispatcher.clearSelection(escape);
    }).not.toThrow();
  });

  it('attempts effects synchronously in order despite throws, rejections and intake refusal', async () => {
    const { context, dispatcher, effects } = recordEffects();
    context.openUrl = async (value) => {
      effects.push(['open_url', value]);
      throw new Error('host refused URL');
    };
    context.copy = (value) => {
      effects.push(['copy', value]);
      throw new Error('clipboard unavailable');
    };
    const intake = vi.fn((value: SelectionValue | null) => {
      effects.push(['select', value]);
      return 'refused' as const;
    });
    context.selection = { key: 'selected_item', intake };
    let rejectState!: (error: Error) => void;
    const pending = new Promise<void>((_resolve, reject) => { rejectState = reject; });
    const setState = context.setState;
    context.setState = (key, value, trigger) => {
      setState?.(key, value, trigger);
      return pending;
    };

    dispatcher.dispatch(triggers.key, [{ type: 'open_url', url }, copy, select, state, refresh]);
    expect(effects).toEqual([
      ['open_url', url], ['copy', ''], ['select', ref],
      ['set_state', 'active_tab', '{literal}', triggers.key], ['refresh', triggers.key],
    ]);
    expect(intake).toHaveBeenCalledExactlyOnceWith(ref);
    rejectState(new Error('state receiver closed'));
    await Promise.resolve();
  });

  it('clears through the same setter intake on exact Escape, even when empty and in disagreement', () => {
    const { context, dispatcher } = recordEffects();
    const prior = { id: 'prior' };
    let held: SelectionValue | null = prior;
    const intake = vi.fn((value: SelectionValue | null) => {
      if (value !== null) return 'refused' as const; // No agreed schema for this setter.
      held = value;
      return 'accepted' as const;
    });
    context.selection = { key: 'selected_item', intake };

    dispatcher.dispatch(triggers.click, [select]);
    dispatcher.clearSelection(triggers.click);
    dispatcher.clearSelection(triggers.refresh);
    dispatcher.clearSelection({ kind: 'key', key: 'Alt+Escape' });
    dispatcher.clearSelection({ kind: 'key', key: 'Enter' });
    expect(intake.mock.calls).toEqual([[ref]]);
    expect(held).toBe(prior);

    dispatcher.clearSelection(escape);
    dispatcher.clearSelection(escape);
    expect(intake.mock.calls).toEqual([[ref], [null], [null]]);
    expect(held).toBeNull();

    delete context.selection;
    dispatcher.clearSelection(escape);
    expect(intake).toHaveBeenCalledTimes(3);
  });
});

it('does not let a committed emit borrow a generation, different page chain or newer draw', () => {
  const resultId = parseDecimalU64('9007199254740993');
  const laterPages = ['9007199254740994', '9007199254740995'].map(parseDecimalU64);
  const announcement: ResultAnnouncement = {
    resultId, generation: parseDecimalU64('12'), targetGeneration: parseDecimalU64('13'),
    descriptorHash: 'ab'.repeat(32), recordType: 'choices/card@1',
    bytes: 100, records: 1, errors: 0, recordsCapped: false, asOfMs: 0, finishedMs: 0, mark: 'current',
  };
  const draw = { session: 2, resultId, announcement };
  expect(matchesViewEmitOffer(draw, [], announcement, 2)).toBe(true);
  expect(matchesViewEmitOffer(draw, laterPages, { ...announcement, laterPages }, 2)).toBe(true);
  for (const change of [
    { resultId: laterPages[0]! }, { generation: parseDecimalU64('13') }, { targetGeneration: undefined },
    { targetGeneration: parseDecimalU64('14') }, { descriptorHash: 'cd'.repeat(32) }, { recordType: 'choices/other@1' },
    { laterPages: laterPages.slice(1) }, { laterPages: [...laterPages].reverse() },
  ]) {
    expect(matchesViewEmitOffer(draw, laterPages, { ...announcement, laterPages, ...change }, 2)).toBe(false);
  }
  expect(matchesViewEmitOffer(draw, [], { ...announcement, laterPages }, 2)).toBe(false);
  expect(matchesViewEmitOffer(draw, [], announcement, 3)).toBe(false);
  expect(matchesViewEmitOffer(draw, [], null, 2)).toBe(false);
});

describe('normalizeViewKey', () => {
  it.each([
    [{ key: 'Enter', code: 'NumpadEnter' }, 'Enter'],
    [{ key: ' ', code: 'Space', shiftKey: true }, 'Shift+Space'],
    [{ key: 'C', code: 'KeyX', ctrlKey: true, altKey: true, shiftKey: true, metaKey: true }, 'Ctrl+Alt+Shift+Meta+c'],
    [{ key: 'Escape', metaKey: true }, 'Meta+Escape'],
    [{ key: 'Escape', repeat: true }, null],
    [{ key: 'Enter', isComposing: true }, null],
    [{ key: 'Ctrl+c' }, null],
    [{ key: 'F13' }, null],
    [{ key: 'Unidentified', code: 'Enter' }, null],
  ] satisfies [KeyboardEventInit, string | null][])('normalizes %j to %s', (init, expected) => {
    expect(normalizeViewKey(new KeyboardEvent('keydown', init))).toBe(expected);
  });
});
