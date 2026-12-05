import {
  formatColour,
  mix,
  opaqueOver,
  parseColour,
  relativeLuminance,
  scale,
  withoutAlpha,
  type Rgba,
} from './colour';
import { ModelError } from './ids';
import derivationJson from './themeDerivation.json';
import presetsJson from './themePresets.json';

export const PRESET_NAMES = ['graphite', 'ink', 'moss', 'paper'] as const;
export type PresetName = (typeof PRESET_NAMES)[number];

/** The names herdr resolves a theme to, in the order herdr lists them. */
export const NAMED_COLOURS = [
  'background',
  'surface',
  'canvas',
  'chrome',
  'popover',
  'raised',
  'hover',
  'selected',
  'border',
  'input',
  'foreground',
  'terminal_foreground',
  'muted',
  'dim',
  'ring',
  'accent',
  'accent_foreground',
  'solid',
  'solid_foreground',
  'selection',
  'cursor',
  'working',
  'blocked',
  'done',
  'idle',
  'unknown',
  'ansi0',
  'ansi1',
  'ansi2',
  'ansi3',
  'ansi4',
  'ansi5',
  'ansi6',
  'ansi7',
  'ansi8',
  'ansi9',
  'ansi10',
  'ansi11',
  'ansi12',
  'ansi13',
  'ansi14',
  'ansi15',
] as const;
export type NamedColour = (typeof NAMED_COLOURS)[number];

/** Every named colour as lowercase hex, with alpha digits where the colour has alpha. */
export type ThemeColors = Record<NamedColour, string>;

/** herdr's theme shape. `foreground` is the terminal text colour. */
export interface ThemeFile {
  background: string;
  foreground: string;
  selection: string;
  cursor?: string;
  ansi: string[];
  colors?: Record<string, string>;
}

export type ThemeChoice = string | { light: string; dark: string };

export interface ResolvedTheme {
  name: string;
  light: boolean;
  colors: ThemeColors;
}

/** The first rule a value breaks. `field` joins keys with a dot and marks array items as [n]. */
export interface Violation {
  field: string;
  reason: string;
}

const NAMED = new Set<string>(NAMED_COLOURS);
const PRESET_SET = new Set<string>(PRESET_NAMES);

export const isNamedColour = (name: string): name is NamedColour => NAMED.has(name);
export const isPresetName = (name: string): name is PresetName => PRESET_SET.has(name);

const ANSI_COUNT = 16;
const OPAQUE_HEX = /^#[0-9a-f]{6}$/i;
const ALPHA_HEX = /^#[0-9a-f]{6}([0-9a-f]{2})?$/i;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

/**
 * Checks the shape of one theme (the themes entry of the app settings, or a herdr theme file),
 * in a fixed order: object, unknown keys, the colours, ansi, then colors.
 */
export function checkThemeFile(value: unknown, field: string): Violation | null {
  if (!isRecord(value)) return { field, reason: 'must be an object' };
  const known = new Set(['background', 'foreground', 'selection', 'cursor', 'ansi', 'colors']);
  for (const key of Object.keys(value).sort()) {
    if (!known.has(key)) return { field: `${field}.${key}`, reason: 'unknown key' };
  }
  for (const key of ['background', 'foreground', 'selection', 'cursor']) {
    const item = value[key];
    if (item === undefined && key === 'cursor') continue;
    if (typeof item !== 'string' || !OPAQUE_HEX.test(item)) {
      return { field: `${field}.${key}`, reason: 'must be a six digit hex colour' };
    }
  }
  const ansi = value['ansi'];
  if (!Array.isArray(ansi) || ansi.length !== ANSI_COUNT) {
    return { field: `${field}.ansi`, reason: `must be a list of ${ANSI_COUNT} colours` };
  }
  for (const [index, item] of ansi.entries()) {
    if (typeof item !== 'string' || !OPAQUE_HEX.test(item)) {
      return { field: `${field}.ansi[${index}]`, reason: 'must be a six digit hex colour' };
    }
  }
  const colors = value['colors'];
  if (colors === undefined) return null;
  if (!isRecord(colors)) return { field: `${field}.colors`, reason: 'must be an object' };
  for (const key of Object.keys(colors).sort()) {
    if (!isNamedColour(key)) return { field: `${field}.colors.${key}`, reason: 'not a named colour' };
    const item = colors[key];
    if (typeof item !== 'string' || !(ALPHA_HEX.test(item) || isNamedColour(item))) {
      return { field: `${field}.colors.${key}`, reason: 'must be a hex colour or a named colour' };
    }
  }
  return null;
}

const lower = (colour: string): string => colour.toLowerCase();

function normalised(value: Record<string, unknown>): ThemeFile {
  const file: ThemeFile = {
    background: lower(String(value['background'])),
    foreground: lower(String(value['foreground'])),
    selection: lower(String(value['selection'])),
    ansi: (value['ansi'] as string[]).map(lower),
  };
  if (typeof value['cursor'] === 'string') file.cursor = lower(value['cursor']);
  if (isRecord(value['colors'])) {
    file.colors = Object.fromEntries(
      Object.entries(value['colors']).map(([key, item]) => [key, lower(String(item))]),
    );
  }
  return file;
}

/** A herdr theme file as herdr reads it: unknown keys are ignored, bad optional parts are dropped. */
function tolerantTheme(value: unknown): ThemeFile | null {
  if (!isRecord(value)) return null;
  const colour = (item: unknown): string | null =>
    typeof item === 'string' && ALPHA_HEX.test(item) ? lower(item) : null;
  const background = colour(value['background']);
  const foreground = colour(value['foreground']);
  const selection = colour(value['selection']);
  const ansi = Array.isArray(value['ansi']) ? value['ansi'].map(colour) : [];
  if (background === null || foreground === null || selection === null) return null;
  if (ansi.length !== ANSI_COUNT || ansi.some((item) => item === null)) return null;
  const file: ThemeFile = { background, foreground, selection, ansi: ansi as string[] };
  const cursor = colour(value['cursor']);
  if (cursor !== null) file.cursor = cursor;
  if (isRecord(value['colors'])) {
    const colors: Record<string, string> = {};
    for (const [key, item] of Object.entries(value['colors'])) {
      if (!isNamedColour(key) || typeof item !== 'string') continue;
      if (ALPHA_HEX.test(item) || isNamedColour(item)) colors[key] = lower(item);
    }
    if (Object.keys(colors).length > 0) file.colors = colors;
  }
  return file;
}

/** Strict throws a ModelError on the first violation; tolerant gives null for an unusable theme. */
export function parseThemeFile(value: unknown, mode: 'strict'): ThemeFile;
export function parseThemeFile(value: unknown, mode: 'tolerant'): ThemeFile | null;
export function parseThemeFile(value: unknown, mode: 'strict' | 'tolerant'): ThemeFile | null {
  if (mode === 'tolerant') return tolerantTheme(value);
  const violation = checkThemeFile(value, 'theme');
  if (violation !== null) throw new ModelError(`${violation.field}: ${violation.reason}`);
  return normalised(value as Record<string, unknown>);
}

interface Constants {
  foreground: string;
  hover: string;
  selected: string;
  border: string;
  input: string;
  working: string;
  blocked: string;
  done: string;
  canvas?: string;
  chrome?: string;
}

interface Derivation {
  dark: Constants;
  light: Constants;
  lightLuminance: number;
  ring: number;
  idle: number;
  darkFactors: Record<string, number>;
  lightFactors: Record<string, number>;
}

function parseDerivation(raw: unknown): Derivation {
  const record = (value: unknown, what: string): Record<string, unknown> => {
    if (!isRecord(value)) throw new ModelError(`themeDerivation ${what} must be an object`);
    return value;
  };
  const number = (value: unknown, what: string): number => {
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new ModelError(`themeDerivation ${what} must be a number`);
    }
    return value;
  };
  const colour = (value: unknown, what: string): string => {
    if (typeof value !== 'string' || parseColour(value) === null) {
      throw new ModelError(`themeDerivation ${what} must be a hex colour`);
    }
    return lower(value);
  };
  const factors = (value: unknown, what: string, names: readonly string[]): Record<string, number> => {
    const source = record(value, what);
    return Object.fromEntries(names.map((name) => [name, number(source[name], `${what}.${name}`)]));
  };
  const constants = (value: unknown, what: string, extra: readonly string[]): Constants => {
    const source = record(value, what);
    const read = (name: string): string => colour(source[name], `${what}.${name}`);
    const constant: Constants = {
      foreground: read('foreground'),
      hover: read('hover'),
      selected: read('selected'),
      border: read('border'),
      input: read('input'),
      working: read('working'),
      blocked: read('blocked'),
      done: read('done'),
    };
    for (const name of extra) constant[name as 'canvas' | 'chrome'] = read(name);
    return constant;
  };
  const root = record(raw, 'file');
  return {
    dark: constants(root['dark'], 'dark', []),
    light: constants(root['light'], 'light', ['canvas', 'chrome']),
    lightLuminance: number(root['lightLuminance'], 'lightLuminance'),
    ring: number(root['ring'], 'ring'),
    idle: number(root['idle'], 'idle'),
    darkFactors: factors(root['darkFactors'], 'darkFactors', [
      'canvas',
      'chrome',
      'popover',
      'raised',
      'solidForeground',
      'muted',
      'dim',
    ]),
    lightFactors: factors(root['lightFactors'], 'lightFactors', ['raised', 'muted', 'dim']),
  };
}

function parsePresets(raw: unknown): Record<PresetName, { light: boolean; colors: ThemeColors }> {
  if (!isRecord(raw)) throw new ModelError('themePresets must be an object');
  const presets = {} as Record<PresetName, { light: boolean; colors: ThemeColors }>;
  for (const name of PRESET_NAMES) {
    const entry = raw[name];
    if (!isRecord(entry) || typeof entry['light'] !== 'boolean' || !isRecord(entry['colors'])) {
      throw new ModelError(`themePresets.${name} must hold light and colors`);
    }
    const source = entry['colors'];
    const colors = {} as ThemeColors;
    for (const key of NAMED_COLOURS) {
      const value = source[key];
      if (typeof value !== 'string' || parseColour(value) === null) {
        throw new ModelError(`themePresets.${name}.colors.${key} must be a hex colour`);
      }
      colors[key] = lower(value);
    }
    presets[name] = { light: entry['light'], colors };
  }
  return presets;
}

const DERIVATION = parseDerivation(derivationJson as unknown);

/** herdr's own resolved colours for its four built-in themes we bundle. */
export const PRESETS = parsePresets(presetsJson as unknown);

const rgba = (colour: string): Rgba => {
  const parsed = parseColour(colour);
  if (parsed === null) throw new ModelError(`not a colour: ${colour}`);
  return parsed;
};

/** Light when the surface, or the background where no surface is set, is brighter than the threshold. */
export function themeLightness(file: ThemeFile): boolean {
  const surface = parseColour(file.colors?.['surface'] ?? '') ?? rgba(file.background);
  return relativeLuminance(surface) > DERIVATION.lightLuminance;
}

/** The theme file a preset corresponds to, for copying it into an editable custom theme. */
export function presetFile(name: PresetName): ThemeFile {
  const { colors } = PRESETS[name];
  return {
    background: colors.background,
    foreground: colors.terminal_foreground,
    selection: colors.selection,
    cursor: colors.cursor,
    ansi: Array.from({ length: ANSI_COUNT }, (_, index) => colors[`ansi${index}` as NamedColour]),
  };
}

/** All 42 named colours for a theme file, from the formula fitted to herdr's presets. */
export function deriveThemeColors(file: ThemeFile, light: boolean): ThemeColors {
  const constants = light ? DERIVATION.light : DERIVATION.dark;
  const factors = light ? DERIVATION.lightFactors : DERIVATION.darkFactors;
  const white: Rgba = { r: 255, g: 255, b: 255, a: 255 };
  const B = rgba(file.background);
  const UF = rgba(constants.foreground);
  const ansi = file.ansi.map(rgba);
  const f = (name: string): number => factors[name] ?? 0;
  const out = {
    background: file.background,
    surface: file.background,
    terminal_foreground: file.foreground,
    cursor: file.cursor ?? file.foreground,
    selection: file.selection,
    accent: file.ansi[4] ?? file.background,
    accent_foreground: file.background,
    foreground: constants.foreground,
    solid: constants.foreground,
    ring: formatColour(mix(UF, B, DERIVATION.ring)),
    idle: formatColour(mix(UF, B, DERIVATION.idle)),
    unknown: formatColour(mix(UF, B, DERIVATION.idle)),
    hover: constants.hover,
    selected: constants.selected,
    border: constants.border,
    input: constants.input,
    working: constants.working,
    blocked: constants.blocked,
    done: constants.done,
    muted: formatColour(mix(UF, B, f('muted'))),
    dim: formatColour(mix(UF, B, f('dim'))),
  } as Record<string, string>;
  if (light) {
    out['canvas'] = constants.canvas ?? '';
    out['chrome'] = constants.chrome ?? '';
    out['popover'] = file.background;
    out['raised'] = formatColour(scale(B, f('raised')));
    out['solid_foreground'] = file.background;
  } else {
    out['canvas'] = formatColour(scale(B, f('canvas')));
    out['chrome'] = formatColour(scale(B, f('chrome')));
    out['popover'] = formatColour(mix(B, white, f('popover')));
    out['raised'] = formatColour(mix(B, white, f('raised')));
    out['solid_foreground'] = formatColour(scale(B, f('solidForeground')));
  }
  ansi.forEach((colour, index) => {
    out[`ansi${index}`] = formatColour(colour);
  });
  return out as ThemeColors;
}

/**
 * Sets named colours from overrides. A value is a hex colour, or the name of another colour; a
 * name reads the colour as it was before any override, one level only. Unknown names are ignored.
 */
export function applyColourOverrides(
  colors: ThemeColors,
  overrides: Readonly<Record<string, string>> | undefined,
): ThemeColors {
  if (overrides === undefined) return colors;
  const out = { ...colors };
  for (const [name, value] of Object.entries(overrides)) {
    if (!isNamedColour(name)) continue;
    if (isNamedColour(value)) out[name] = colors[value];
    else if (ALPHA_HEX.test(value)) out[name] = lower(value);
  }
  return out;
}

/**
 * Picks the theme for an appearance and builds its colours. An unknown name gives graphite, or
 * paper on a light appearance. `overrides` apply last, over presets and custom themes alike.
 */
export function resolveTheme(
  choice: ThemeChoice,
  themes: Readonly<Record<string, ThemeFile>>,
  light: boolean,
  overrides?: Readonly<Record<string, string>>,
): ResolvedTheme {
  const name = typeof choice === 'string' ? choice : light ? choice.light : choice.dark;
  let resolved: ResolvedTheme;
  if (isPresetName(name)) {
    resolved = { name, light: PRESETS[name].light, colors: PRESETS[name].colors };
  } else if (Object.hasOwn(themes, name)) {
    const file = themes[name] as ThemeFile;
    const fileLight = themeLightness(file);
    resolved = {
      name,
      light: fileLight,
      colors: applyColourOverrides(deriveThemeColors(file, fileLight), file.colors),
    };
  } else {
    const fallback: PresetName = light ? 'paper' : 'graphite';
    resolved = { name: fallback, light: PRESETS[fallback].light, colors: PRESETS[fallback].colors };
  }
  return { ...resolved, colors: applyColourOverrides(resolved.colors, overrides) };
}

/** The colour as an opaque value over the theme background; used for terminal colours. */
export function opaqueColour(colour: string, background: string): string {
  return formatColour(opaqueOver(rgba(colour), withoutAlpha(rgba(background))));
}
