import { describe, expect, it } from 'vitest';
import type { ParamListing, PanelTypeListing, SettingsListing, SpacePlugins } from '../../src/model/panels';
import { CHANGES_PANEL_TYPE, EVENTS_PANEL_TYPE } from '../../src/model/builtInPanels';
import { builtInGroups, neededParams, otherParams, parseField, pickerGroups, sameScalar } from '../../src/model/pluginPicker';

function param(change: Partial<ParamListing> & { name: string }): ParamListing {
  return {
    kind: 'string',
    title: null,
    description: null,
    required: true,
    default: null,
    enumValues: null,
    constValue: null,
    minimum: null,
    maximum: null,
    minLength: null,
    maxLength: null,
    pattern: null,
    format: null,
    setting: null,
    ...change,
  };
}

const settings = (values: [string, string | number | boolean][], state: SettingsListing['state'] = 'loaded'): SettingsListing => ({
  state,
  values: new Map(values),
  reason: null,
});

const type = (params: ParamListing[]): PanelTypeListing => ({
  reference: 'gh@1/prs',
  panelType: 'prs',
  title: 'Pull requests',
  produces: 'table',
  params,
});

describe('pickerGroups', () => {
  it('lists plugins in order, then skipped ones as disabled groups', () => {
    const listing: SpacePlugins = {
      space: '/work',
      plugins: [
        { name: 'gh', major: 1, release: '1.0.0', scope: 'host', description: 'GitHub', availability: 'available', message: null, types: [type([])] },
        { name: 'old', major: 2, release: '2.0.0', scope: 'project', description: null, availability: 'lockfile_mismatch', message: 'lock differs', types: [type([])] },
      ],
      skipped: [{ plugin: 'big@1', reason: 'too large' }],
      settings: settings([]),
    };
    expect(pickerGroups(listing).map(({ id, enabled, reason, description }) => ({ id, enabled, reason, description }))).toEqual([
      { id: 'gh@1', enabled: true, reason: null, description: 'GitHub' },
      { id: 'old@2', enabled: false, reason: 'lock differs', description: null },
      { id: 'big@1', enabled: false, reason: 'too large', description: null },
    ]);
  });
});

describe('neededParams', () => {
  const asked = param({ name: 'repo' });
  const viaSetting = param({ name: 'org', setting: 'gh.org' });
  const withDefault = param({ name: 'state', default: 'open' });
  const optional = param({ name: 'label', required: false });

  it('asks required params with no default and no setting value', () => {
    expect(neededParams(type([asked, viaSetting, withDefault, optional]), settings([]))).toEqual([asked, viaSetting]);
  });

  it('does not ask a param a loaded setting resolves', () => {
    expect(neededParams(type([asked, viaSetting]), settings([['gh.org', 'acme']]))).toEqual([asked]);
  });

  it('asks it when the settings are not loaded', () => {
    expect(neededParams(type([viaSetting]), settings([['gh.org', 'acme']], 'unusable'))).toEqual([viaSetting]);
  });

  it('still asks a const param', () => {
    const fixed = param({ name: 'kind', constValue: 'pr' });
    expect(neededParams(type([fixed]), settings([]))).toEqual([fixed]);
  });
});

describe('otherParams', () => {
  it('prefills from a setting, then a default, else nothing', () => {
    const fromSetting = param({ name: 'org', setting: 'gh.org' });
    const fromDefault = param({ name: 'state', default: 'open' });
    const bare = param({ name: 'label', required: false });
    const needed = param({ name: 'repo' });
    expect(otherParams(type([needed, fromSetting, fromDefault, bare]), settings([['gh.org', 'acme']]))).toEqual([
      { param: fromSetting, prefill: { value: 'acme', from: 'setting', key: 'gh.org' } },
      { param: fromDefault, prefill: { value: 'open', from: 'default' } },
      { param: bare, prefill: null },
    ]);
  });
});

describe('parseField', () => {
  it('requires a value', () => {
    expect(parseField(param({ name: 'a' }), '  ')).toEqual({ error: 'Enter a value.' });
  });

  it('reads integers strictly', () => {
    const p = param({ name: 'n', kind: 'integer', minimum: 1, maximum: 10 });
    expect(parseField(p, '5')).toEqual({ value: 5 });
    expect('error' in parseField(p, '5.5')).toBe(true);
    expect('error' in parseField(p, '0')).toBe(true);
    expect('error' in parseField(p, '11')).toBe(true);
    expect('error' in parseField(param({ name: 'n', kind: 'integer' }), '9007199254740993')).toBe(true);
  });

  it('reads finite numbers', () => {
    const p = param({ name: 'n', kind: 'number' });
    expect(parseField(p, '2.5')).toEqual({ value: 2.5 });
    expect('error' in parseField(p, 'abc')).toBe(true);
    expect('error' in parseField(p, 'Infinity')).toBe(true);
  });

  it('measures string length in UTF-8 bytes', () => {
    const p = param({ name: 's', maxLength: 3 });
    expect(parseField(p, 'abc')).toEqual({ value: 'abc' });
    expect('error' in parseField(p, 'é€')).toBe(true);
    expect('error' in parseField(param({ name: 's', minLength: 3 }), 'é')).toBe(true);
    expect('error' in parseField(param({ name: 's', minLength: 3 }), 'é1')).toBe(false);
  });

  it('checks enum membership and booleans', () => {
    const p = param({ name: 'e', enumValues: ['a', 'b'] });
    expect(parseField(p, 'a')).toEqual({ value: 'a' });
    expect('error' in parseField(p, 'c')).toBe(true);
    expect(parseField(param({ name: 'b', kind: 'boolean' }), 'true')).toEqual({ value: true });
  });
});

describe('sameScalar', () => {
  it('needs the same kind and value', () => {
    expect(sameScalar('1', 1)).toBe(false);
    expect(sameScalar(1, 1)).toBe(true);
    expect(sameScalar(true, true)).toBe(true);
  });
});

describe('builtInGroups', () => {
  it('lists_the_built_in_group_with_its_types', () => {
    expect(builtInGroups()).toEqual([
      {
        id: 'combine@1',
        name: 'Built-in',
        description: 'Panels that come with Combine',
        enabled: true,
        reason: null,
        types: [EVENTS_PANEL_TYPE, CHANGES_PANEL_TYPE],
      },
    ]);
  });
});
