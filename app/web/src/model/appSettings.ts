import { asRecord, ModelError } from './ids';
import {
  checkThemeFile,
  isPresetName,
  parseThemeFile,
  type ThemeChoice,
  type ThemeFile,
  type Violation,
} from './theme';

/** Combine's own look settings (the file under the client data folder). Every key but version is optional. */
export interface AppSettings {
  version: 1;
  follow_herdr?: boolean;
  theme?: ThemeChoice;
  themes?: Record<string, ThemeFile>;
  font?: string;
  font_size?: number;
  font_weight?: number;
  font_weight_bold?: number;
  ui_font?: string;
  terminal_line_height?: number;
  terminal_cell_width?: number;
  minimum_contrast?: number;
}

export const SETTINGS_DEFAULTS = {
  follow_herdr: true,
  theme: 'graphite',
  font: 'JetBrains Mono',
  font_size: 15,
  font_weight: 500,
  font_weight_bold: 700,
  ui_font: 'Inter',
  terminal_line_height: 1,
  terminal_cell_width: 1,
  minimum_contrast: 1,
} as const;

/** Inclusive limits for the numeric settings. */
export const RANGES = {
  font_size: [8, 32],
  font_weight: [100, 900],
  font_weight_bold: [100, 900],
  terminal_line_height: [0.8, 2],
  terminal_cell_width: [0.8, 2],
  minimum_contrast: [1, 21],
} as const;

const KEYS = new Set([
  'version',
  'follow_herdr',
  'theme',
  'themes',
  'font',
  'font_size',
  'font_weight',
  'font_weight_bold',
  'ui_font',
  'terminal_line_height',
  'terminal_cell_width',
  'minimum_contrast',
]);

const MAX_THEMES = 16;
const THEME_NAME = /^[a-z0-9][a-z0-9-]{0,63}$/;
const FONT_NAME_MAX = 128;
const FONT_NAME_BANNED = /['"\\,;{}]/;
const CONTROL = /\p{Cc}/u;

/** 1 to 128 characters, no leading or trailing space, no control characters, none of the quote or list characters. */
export function isValidFontName(name: string): boolean {
  const length = [...name].length;
  return (
    length >= 1 &&
    length <= FONT_NAME_MAX &&
    name === name.trim() &&
    !CONTROL.test(name) &&
    !FONT_NAME_BANNED.test(name)
  );
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

function checkNumber(
  value: unknown,
  field: string,
  [min, max]: readonly [number, number],
  integral = false,
): Violation | null {
  if (typeof value !== 'number' || !Number.isFinite(value)) return { field, reason: 'must be a number' };
  if (value < min || value > max) return { field, reason: `must be from ${min} to ${max}` };
  if (integral && !Number.isInteger(value)) return { field, reason: 'must be a whole number' };
  return null;
}

function checkThemes(value: unknown): Violation | null {
  if (!isRecord(value)) return { field: 'themes', reason: 'must be an object' };
  const names = Object.keys(value).sort();
  if (names.length > MAX_THEMES) return { field: 'themes', reason: `at most ${MAX_THEMES} themes` };
  for (const name of names) {
    if (!THEME_NAME.test(name) || isPresetName(name)) {
      return { field: `themes.${name}`, reason: 'not a usable theme name' };
    }
    const violation = checkThemeFile(value[name], `themes.${name}`);
    if (violation !== null) return violation;
  }
  return null;
}

function checkThemeChoice(value: unknown, themes: Record<string, unknown>): Violation | null {
  const exists = (name: unknown): boolean =>
    typeof name === 'string' && (isPresetName(name) || Object.hasOwn(themes, name));
  if (typeof value === 'string') {
    return exists(value) ? null : { field: 'theme', reason: 'unknown theme' };
  }
  if (!isRecord(value)) return { field: 'theme', reason: 'must be a name or a light and dark pair' };
  for (const key of Object.keys(value).sort()) {
    if (key !== 'light' && key !== 'dark') return { field: `theme.${key}`, reason: 'unknown key' };
  }
  for (const key of ['light', 'dark']) {
    if (!exists(value[key])) return { field: `theme.${key}`, reason: 'must name a theme' };
  }
  return null;
}

/**
 * The first rule the parsed value breaks, or null. The order is fixed and the Rust settings
 * check follows it, so both runtimes name the same field for the same file.
 */
export function checkAppSettings(value: unknown): Violation | null {
  if (!isRecord(value)) return { field: '', reason: 'must be an object' };
  for (const key of Object.keys(value).sort()) {
    if (!KEYS.has(key)) return { field: key, reason: 'unknown key' };
  }
  if (value['version'] !== 1) return { field: 'version', reason: 'must be 1' };
  if (value['follow_herdr'] !== undefined && typeof value['follow_herdr'] !== 'boolean') {
    return { field: 'follow_herdr', reason: 'must be true or false' };
  }
  if (value['themes'] !== undefined) {
    const violation = checkThemes(value['themes']);
    if (violation !== null) return violation;
  }
  if (value['theme'] !== undefined) {
    const themes = isRecord(value['themes']) ? value['themes'] : {};
    const violation = checkThemeChoice(value['theme'], themes);
    if (violation !== null) return violation;
  }
  const fontViolation = (key: 'font' | 'ui_font'): Violation | null => {
    const name = value[key];
    if (name === undefined) return null;
    return typeof name === 'string' && isValidFontName(name)
      ? null
      : { field: key, reason: 'not a usable font name' };
  };
  const numberViolation = (key: keyof typeof RANGES): Violation | null => {
    const given = value[key];
    if (given === undefined) return null;
    return checkNumber(given, key, RANGES[key], key === 'font_weight' || key === 'font_weight_bold');
  };
  const order = [
    () => fontViolation('font'),
    () => numberViolation('font_size'),
    () => numberViolation('font_weight'),
    () => numberViolation('font_weight_bold'),
    () => fontViolation('ui_font'),
    () => numberViolation('terminal_line_height'),
    () => numberViolation('terminal_cell_width'),
    () => numberViolation('minimum_contrast'),
  ];
  for (const check of order) {
    const violation = check();
    if (violation !== null) return violation;
  }
  return null;
}

function parseSettings(value: unknown): AppSettings {
  const violation = checkAppSettings(value);
  if (violation !== null) throw new ModelError(`settings.${violation.field}: ${violation.reason}`);
  const source = value as Record<string, unknown>;
  const settings: AppSettings = { version: 1 };
  for (const key of Object.keys(source)) {
    const item = source[key];
    if (key === 'themes') {
      settings.themes = Object.fromEntries(
        Object.entries(item as Record<string, unknown>).map(([name, file]) => [
          name,
          parseThemeFile(file, 'strict'),
        ]),
      );
    } else if (key !== 'version') {
      (settings as unknown as Record<string, unknown>)[key] = item;
    }
  }
  return settings;
}

/** What an app_settings reply holds. `base` names the snapshot the settings came from; a save sends it back. */
export interface AppSettingsLoad {
  settings: AppSettings;
  error: string | null;
  base: number;
}

/** The app_settings reply: the stored settings (absent keys stay absent), a load error, if any, and the base. */
export function parseAppSettingsLoad(value: unknown): AppSettingsLoad {
  const record = asRecord(value, 'app settings reply');
  const error = record['error'];
  if (error !== null && typeof error !== 'string') {
    throw new ModelError('app settings error must be a string or null');
  }
  return { settings: parseSettings(record['settings']), error, base: parseBase(record['base']) };
}

/** A base is a positive whole number. */
export function parseBase(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new ModelError('app settings base must be a positive whole number');
  }
  return value;
}
