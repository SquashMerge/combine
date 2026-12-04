import { asRecord, ModelError } from './ids';

export type HerdrStatus = 'present' | 'absent' | 'unreadable';

/** The theme herdr shows: a name, or a light and dark pair whose halves may be unset. */
export type HerdrTheme = string | { light: string | null; dark: string | null };

export interface HerdrLook {
  layout: string;
  theme: HerdrTheme | null;
  /** Raw theme files for the non-preset names herdr uses; parsed tolerantly where they are used. */
  themes: Record<string, unknown>;
  colors: Record<string, string>;
  font: string | null;
  font_size: number | null;
  font_weight: number | null;
  font_weight_bold: number | null;
  ui_font: string | null;
  terminal_line_height: number | null;
  terminal_cell_width: number | null;
  minimum_contrast: number | null;
  appearance: 'light' | 'dark' | null;
  zoom: number | null;
}

/** What the app reports about herdr's client config on this Mac. */
export interface HerdrLookReport {
  revision: number;
  status: HerdrStatus;
  home: string;
  detail: string | null;
  look: HerdrLook | null;
}

function str(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

function nullable<T>(value: unknown, what: string, read: (v: unknown, w: string) => T): T | null {
  return value === null ? null : read(value, what);
}

function num(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) throw new ModelError(`${what} must be a number`);
  return value;
}

function parseTheme(value: unknown, what: string): HerdrTheme {
  if (typeof value === 'string') return value;
  const record = asRecord(value, what);
  return {
    light: nullable(record['light'], `${what}.light`, str),
    dark: nullable(record['dark'], `${what}.dark`, str),
  };
}

function parseLook(value: unknown): HerdrLook {
  const record = asRecord(value, 'herdr look');
  const appearance = record['appearance'];
  if (appearance !== null && appearance !== 'light' && appearance !== 'dark') {
    throw new ModelError('herdr look appearance must be light, dark or null');
  }
  const colors = asRecord(record['colors'], 'herdr look colors');
  return {
    layout: str(record['layout'], 'herdr look layout'),
    theme: nullable(record['theme'], 'herdr look theme', parseTheme),
    themes: { ...asRecord(record['themes'], 'herdr look themes') },
    colors: Object.fromEntries(
      Object.entries(colors).map(([name, colour]) => [name, str(colour, `herdr look colors.${name}`)]),
    ),
    font: nullable(record['font'], 'herdr look font', str),
    font_size: nullable(record['font_size'], 'herdr look font_size', num),
    font_weight: nullable(record['font_weight'], 'herdr look font_weight', num),
    font_weight_bold: nullable(record['font_weight_bold'], 'herdr look font_weight_bold', num),
    ui_font: nullable(record['ui_font'], 'herdr look ui_font', str),
    terminal_line_height: nullable(record['terminal_line_height'], 'herdr look terminal_line_height', num),
    terminal_cell_width: nullable(record['terminal_cell_width'], 'herdr look terminal_cell_width', num),
    minimum_contrast: nullable(record['minimum_contrast'], 'herdr look minimum_contrast', num),
    appearance,
    zoom: nullable(record['zoom'], 'herdr look zoom', num),
  };
}

/** Parses the herdr_look reply and the herdr-look-changed payload; unknown fields are ignored. */
export function parseHerdrLookReport(value: unknown): HerdrLookReport {
  const record = asRecord(value, 'herdr look report');
  const revision = record['revision'];
  if (typeof revision !== 'number' || !Number.isInteger(revision) || revision < 1) {
    throw new ModelError('herdr look revision must be a positive integer');
  }
  const status = record['status'];
  if (status !== 'present' && status !== 'absent' && status !== 'unreadable') {
    throw new ModelError('herdr look status must be present, absent or unreadable');
  }
  return {
    revision,
    status,
    home: str(record['home'], 'herdr look home'),
    detail: nullable(record['detail'], 'herdr look detail', str),
    look: nullable(record['look'], 'herdr look', (v) => parseLook(v)),
  };
}
