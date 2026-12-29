import type {
  ParamListing,
  PanelTypeListing,
  ScalarValue,
  SettingsListing,
  SpacePlugins,
} from './panels';
import { CHANGES_PANEL_TYPE, EVENTS_PANEL_TYPE } from './builtInPanels';

/** One plugin in the picker: its panel types, and whether they can be placed. */
export interface PickerGroup {
  /** `<name>@<major>`; unique across the groups of one listing. */
  id: string;
  name: string;
  description: string | null;
  enabled: boolean;
  /** Why the group's types can't be placed; null for an available plugin. */
  reason: string | null;
  types: PanelTypeListing[];
}

const NOT_AVAILABLE = 'This plugin is not available.';

/** The listing's plugins in listing order, then the plugins the host skipped as disabled groups. */
export function pickerGroups(listing: SpacePlugins): PickerGroup[] {
  const groups: PickerGroup[] = listing.plugins.map((plugin) => {
    const enabled = plugin.availability === 'available';
    return {
      id: `${plugin.name}@${plugin.major}`,
      name: plugin.name,
      description: plugin.description,
      enabled,
      reason: enabled ? null : (plugin.message ?? NOT_AVAILABLE),
      types: plugin.types,
    };
  });
  for (const skipped of listing.skipped) {
    groups.push({
      id: skipped.plugin,
      name: skipped.plugin,
      description: null,
      enabled: false,
      reason: skipped.reason,
      types: [],
    });
  }
  return groups;
}

/** Whether a panel of this type is drawn by a page of its plugin, which adding the panel approves too. */
export function drawsOwnPage({ produces }: PanelTypeListing): boolean {
  return produces === 'combine/page@1';
}

/** The plugin's type `reference`, when a panel of it can be made as the host lists it now. */
export function typeToPlace(listing: SpacePlugins | null, reference: string): PanelTypeListing | null {
  if (listing === null || listing.settings.state === 'loading') return null;
  const usable = listing.plugins.filter(({ availability }) => availability === 'available');
  return usable.flatMap(({ types }) => types).find((type) => type.reference === reference) ?? null;
}

/** The panels that come with Combine, listed after the plugins. */
export function builtInGroups(): PickerGroup[] {
  return [
    {
      id: 'combine@1',
      name: 'Built-in',
      description: 'Panels that come with Combine',
      enabled: true,
      reason: null,
      types: [EVENTS_PANEL_TYPE, CHANGES_PANEL_TYPE],
    },
  ];
}

/** Whether a setting gives `param` its value now: it names a key the loaded settings hold. */
function resolvedBySetting(param: ParamListing, settings: SettingsListing): boolean {
  return param.setting !== null && settings.state === 'loaded' && settings.values.has(param.setting);
}

/** The parameters the form asks for: required, with no default and no setting value. */
export function neededParams(type: PanelTypeListing, settings: SettingsListing): ParamListing[] {
  return type.params.filter(
    (param) => param.required && param.default === null && !resolvedBySetting(param, settings),
  );
}

export type Prefill =
  | { value: ScalarValue; from: 'setting'; key: string }
  | { value: ScalarValue; from: 'default' };

export interface OtherParam {
  param: ParamListing;
  /** Where the value the panel would get comes from; null when nothing gives it one. */
  prefill: Prefill | null;
}

/** Every parameter the form doesn't ask for, with the value it would have without being asked. */
export function otherParams(type: PanelTypeListing, settings: SettingsListing): OtherParam[] {
  const needed = new Set(neededParams(type, settings));
  return type.params
    .filter((param) => !needed.has(param))
    .map((param) => {
      if (param.setting !== null && resolvedBySetting(param, settings)) {
        const value = settings.values.get(param.setting) as ScalarValue;
        return { param, prefill: { value, from: 'setting', key: param.setting } };
      }
      if (param.default !== null) return { param, prefill: { value: param.default, from: 'default' } };
      return { param, prefill: null };
    });
}

/** The same value as the daemon's `same_setting_value`: the same kind, and equal. */
export function sameScalar(a: ScalarValue, b: ScalarValue): boolean {
  return typeof a === typeof b && a === b;
}

const INTEGER = /^-?\d+$/;

function utf8Length(text: string): number {
  return new TextEncoder().encode(text).length;
}

/**
 * Reads what the user typed as a value of the parameter's type, checking what the form can:
 * non-empty, the type, `const`, enum membership, `minimum`/`maximum` and `minLength`/`maxLength`
 * (in UTF-8 bytes). `pattern` and `format` are the daemon's to check.
 */
export function parseField(param: ParamListing, raw: string): { value: ScalarValue } | { error: string } {
  let value: ScalarValue;
  if (param.kind === 'boolean') {
    if (raw !== 'true' && raw !== 'false') return { error: 'Choose true or false.' };
    value = raw === 'true';
  } else if (raw.trim() === '') {
    return { error: 'Enter a value.' };
  } else if (param.kind === 'string') {
    value = raw;
  } else if (param.kind === 'integer') {
    const trimmed = raw.trim();
    const parsed = Number(trimmed);
    if (!INTEGER.test(trimmed) || !Number.isSafeInteger(parsed)) return { error: 'Enter a whole number.' };
    value = parsed;
  } else {
    const parsed = Number(raw.trim());
    if (!Number.isFinite(parsed)) return { error: 'Enter a number.' };
    value = parsed;
  }
  if (typeof value === 'number') {
    if (param.minimum !== null && value < param.minimum) return { error: `Must be at least ${param.minimum}.` };
    if (param.maximum !== null && value > param.maximum) return { error: `Must be at most ${param.maximum}.` };
  }
  if (typeof value === 'string') {
    const length = utf8Length(value);
    if (param.minLength !== null && length < param.minLength) {
      return { error: `Must be at least ${param.minLength} bytes.` };
    }
    if (param.maxLength !== null && length > param.maxLength) {
      return { error: `Must be at most ${param.maxLength} bytes.` };
    }
  }
  if (param.constValue !== null && !sameScalar(value, param.constValue)) {
    return { error: `Must be ${String(param.constValue)}.` };
  }
  if (param.enumValues !== null && !param.enumValues.some((allowed) => sameScalar(allowed, value))) {
    return { error: 'Choose one of the listed values.' };
  }
  return { value };
}
