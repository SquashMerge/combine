import { SETTINGS_DEFAULTS, isValidFontName, type AppSettings } from './appSettings';
import { type Rgba, contrastRatio, formatColour, mix, opaqueOver, parseColour, withAlpha, withoutAlpha } from './colour';
import type { HerdrLookReport } from './herdrLook';
import {
  isPresetName,
  opaqueColour,
  parseThemeFile,
  resolveTheme,
  type ResolvedTheme,
  type ThemeChoice,
  type ThemeColors,
  type ThemeFile,
} from './theme';
import { BUNDLED_FONT, CHANGED_PURPLE, FONT_FAMILY } from './tokens';

/** What the daemon is told about the terminal: foreground, background and cursor, all opaque. */
export interface DisplayColours {
  foreground: string;
  background: string;
  cursor: string;
}

/** xterm's theme keys, all opaque lowercase hex. */
export interface TerminalTheme {
  foreground: string;
  background: string;
  cursor: string;
  cursorAccent: string;
  selectionBackground: string;
  black: string;
  red: string;
  green: string;
  yellow: string;
  blue: string;
  magenta: string;
  cyan: string;
  white: string;
  brightBlack: string;
  brightRed: string;
  brightGreen: string;
  brightYellow: string;
  brightBlue: string;
  brightMagenta: string;
  brightCyan: string;
  brightWhite: string;
}

export interface TerminalLook {
  fontFamily: string;
  fontSize: number;
  fontWeight: number;
  fontWeightBold: number;
  lineHeight: number;
  letterSpacing: number;
  minimumContrastRatio: number;
  theme: TerminalTheme;
  /** The two terminal faces as FontFaceSet specs, for the family in use. */
  faces: string[];
}

export interface FontChoice {
  requested: string;
  used: string;
  available: boolean;
}

export interface Look {
  source: 'own' | 'herdr';
  theme: ResolvedTheme;
  /** The theme it would have when it is dark instead of light, or the other way round. */
  otherTheme: ResolvedTheme;
  terminal: TerminalLook;
  uiFontFamily: string;
  terminalFont: FontChoice;
  uiFont: FontChoice;
}

export interface LookInputs {
  settings: AppSettings;
  herdr: HerdrLookReport | null;
  systemDark: boolean;
  isFontAvailable: (name: string) => boolean;
}

/** The CSS variables the look sets on the root. */
export const LOOK_VARIABLE_NAMES = [
  '--ink',
  '--surface',
  '--raised',
  '--chrome',
  '--terminal-background',
  '--text',
  '--text-muted',
  '--control-border',
  '--purple',
  '--lavender',
  '--amber',
  '--success',
  '--danger',
  '--chrome-danger',
  '--selection',
  '--scrim',
  '--diff-added',
  '--diff-removed',
  '--diff-changed',
  '--diff-mark',
  '--diff-muted',
  '--changed',
  '--series-0',
  '--series-1',
  '--series-2',
  '--series-3',
  '--series-4',
  '--series-5',
  '--font-ui',
  '--font-mono',
] as const;

const SERIES_COLOURS = ['ansi4', 'ansi3', 'ansi2', 'ansi1', 'ansi5', 'ansi6'] as const;
const SCRIM_ALPHA = 0x99;
const TEXT_MINIMUM = 4.5;
const CHROME_DANGER_STEPS = 20;
const DIFF_TINT = { dark: 0.2, light: 0.12 } as const;
const DIFF_MARK_TINT = { dark: 0.4, light: 0.3 } as const;
const DIFF_MUTED_STEPS = 20;
const CHANGED_TINT = 0.5;
const BLACK: Rgba = { r: 0, g: 0, b: 0, a: 255 };
const WHITE: Rgba = { r: 255, g: 255, b: 255, a: 255 };
const LETTER_SPACING_PER_CELL = 0.6;

const clamp = (value: number, min: number, max: number): number => Math.min(max, Math.max(min, value));
const round2 = (value: number): number => Math.round(value * 100) / 100;
const round1 = (value: number): number => Math.round(value * 10) / 10;

interface FontPick {
  choice: FontChoice;
  family: string;
}

/** A bundled name is always available; any other name needs the probe. An unavailable name falls back. */
function pickFont(
  requested: string,
  bundled: string,
  chain: string,
  isFontAvailable: (name: string) => boolean,
): FontPick {
  if (requested.toLowerCase() === bundled.toLowerCase()) {
    return { choice: { requested, used: bundled, available: true }, family: chain };
  }
  const bundledOther = Object.values(BUNDLED_FONT).find((name) => name.toLowerCase() === requested.toLowerCase());
  if (bundledOther !== undefined) {
    return { choice: { requested, used: bundledOther, available: true }, family: `'${bundledOther}', ${chain}` };
  }
  if (!isFontAvailable(requested)) {
    return { choice: { requested, used: bundled, available: false }, family: chain };
  }
  return { choice: { requested, used: requested, available: true }, family: `'${requested}', ${chain}` };
}

function terminalTheme(colors: ThemeColors): TerminalTheme {
  const background = formatColour(withoutAlpha(parseColourOrThrow(colors.background)));
  const over = (colour: string): string => opaqueColour(colour, background);
  return {
    foreground: over(colors.terminal_foreground),
    background,
    cursor: over(colors.cursor),
    cursorAccent: background,
    selectionBackground: over(colors.selection),
    black: over(colors.ansi0),
    red: over(colors.ansi1),
    green: over(colors.ansi2),
    yellow: over(colors.ansi3),
    blue: over(colors.ansi4),
    magenta: over(colors.ansi5),
    cyan: over(colors.ansi6),
    white: over(colors.ansi7),
    brightBlack: over(colors.ansi8),
    brightRed: over(colors.ansi9),
    brightGreen: over(colors.ansi10),
    brightYellow: over(colors.ansi11),
    brightBlue: over(colors.ansi12),
    brightMagenta: over(colors.ansi13),
    brightCyan: over(colors.ansi14),
    brightWhite: over(colors.ansi15),
  };
}

function parseColourOrThrow(colour: string): NonNullable<ReturnType<typeof parseColour>> {
  const parsed = parseColour(colour);
  if (parsed === null) throw new Error(`not a colour: ${colour}`);
  return parsed;
}

interface Resolved {
  source: 'own' | 'herdr';
  choice: ThemeChoice;
  themes: Record<string, ThemeFile>;
  overrides: Record<string, string> | undefined;
  light: boolean;
  font: string;
  size: number;
  weight: number;
  bold: number;
  lineHeight: number;
  cellWidth: number;
  minimumContrast: number;
  uiFont: string;
}

function ownValues(inputs: LookInputs): Resolved {
  const { settings } = inputs;
  return {
    source: 'own',
    choice: settings.theme ?? SETTINGS_DEFAULTS.theme,
    themes: settings.themes ?? {},
    overrides: undefined,
    light: !inputs.systemDark,
    font: settings.font ?? SETTINGS_DEFAULTS.font,
    size: settings.font_size ?? SETTINGS_DEFAULTS.font_size,
    weight: settings.font_weight ?? SETTINGS_DEFAULTS.font_weight,
    bold: settings.font_weight_bold ?? SETTINGS_DEFAULTS.font_weight_bold,
    lineHeight: settings.terminal_line_height ?? SETTINGS_DEFAULTS.terminal_line_height,
    cellWidth: settings.terminal_cell_width ?? SETTINGS_DEFAULTS.terminal_cell_width,
    minimumContrast: settings.minimum_contrast ?? SETTINGS_DEFAULTS.minimum_contrast,
    uiFont: settings.ui_font ?? SETTINGS_DEFAULTS.ui_font,
  };
}

const HERDR_DEFAULT_PAIR = { light: 'paper', dark: 'graphite' } as const;

function herdrValues(inputs: LookInputs, report: HerdrLookReport): Resolved | null {
  const look = report.look;
  if (look === null) return null;
  const theme = look.theme;
  const choice: ThemeChoice =
    theme === null
      ? HERDR_DEFAULT_PAIR
      : typeof theme === 'string'
        ? theme
        : { light: theme.light ?? HERDR_DEFAULT_PAIR.light, dark: theme.dark ?? HERDR_DEFAULT_PAIR.dark };
  const themes: Record<string, ThemeFile> = {};
  for (const [name, raw] of Object.entries(look.themes)) {
    if (isPresetName(name)) continue;
    const file = parseThemeFile(raw, 'tolerant');
    if (file !== null) themes[name] = file;
  }
  const dark = look.appearance === null ? inputs.systemDark : look.appearance === 'dark';
  const size = clamp(look.font_size ?? 14, 6, 72) * clamp(round2(look.zoom ?? 1), 0.5, 3);
  return {
    source: 'herdr',
    choice,
    themes,
    overrides: look.colors,
    light: !dark,
    font: look.font !== null && isValidFontName(look.font) ? look.font : BUNDLED_FONT.mono,
    size: round1(size),
    weight: clamp(Math.round(look.font_weight ?? 500), 100, 900),
    bold: clamp(Math.round(look.font_weight_bold ?? 700), 100, 900),
    lineHeight: clamp(look.terminal_line_height ?? 1, 0.8, 2),
    cellWidth: clamp(look.terminal_cell_width ?? 1, 0.8, 2),
    minimumContrast: clamp(look.minimum_contrast ?? 1, 1, 21),
    uiFont: look.ui_font !== null && isValidFontName(look.ui_font) ? look.ui_font : BUNDLED_FONT.ui,
  };
}

/**
 * Turns the settings and herdr's report into the look. While following (the setting defaults to
 * on, and herdr's config must be present) only herdr's values apply, with herdr's own defaults
 * filling its gaps; otherwise Combine's settings apply over its defaults.
 */
export function resolveLook(inputs: LookInputs): Look {
  const following =
    (inputs.settings.follow_herdr ?? SETTINGS_DEFAULTS.follow_herdr) && inputs.herdr?.status === 'present';
  const values = (following && inputs.herdr !== null ? herdrValues(inputs, inputs.herdr) : null) ?? ownValues(inputs);
  const theme = resolveTheme(values.choice, values.themes, values.light, values.overrides);
  const other = resolveTheme(values.choice, values.themes, !theme.light, values.overrides);
  // One theme for both appearances has no other: a preset stands for it.
  const otherTheme = other.light !== theme.light ? other : resolveTheme(theme.light ? 'graphite' : 'paper', {}, !theme.light);
  const terminalFont = pickFont(values.font, BUNDLED_FONT.mono, FONT_FAMILY.mono, inputs.isFontAvailable);
  const uiFont = pickFont(values.uiFont, BUNDLED_FONT.ui, FONT_FAMILY.ui, inputs.isFontAvailable);
  const used = terminalFont.choice.used;
  return {
    source: values.source,
    theme,
    otherTheme,
    terminal: {
      fontFamily: terminalFont.family,
      fontSize: values.size,
      fontWeight: values.weight,
      fontWeightBold: values.bold,
      lineHeight: Math.max(1, values.lineHeight),
      letterSpacing: Math.round((values.cellWidth - 1) * LETTER_SPACING_PER_CELL * values.size) + 0,
      minimumContrastRatio: values.minimumContrast,
      theme: terminalTheme(theme.colors),
      faces: [`${values.weight} ${values.size}px '${used}'`, `${values.bold} ${values.size}px '${used}'`],
    },
    uiFontFamily: uiFont.family,
    terminalFont: terminalFont.choice,
    uiFont: uiFont.choice,
  };
}

export const DEFAULT_LOOK: Look = resolveLook({
  settings: { version: 1 },
  herdr: null,
  systemDark: true,
  isFontAvailable: () => false,
});

export function displayColours(terminal: TerminalLook): DisplayColours {
  return {
    foreground: terminal.theme.foreground,
    background: terminal.theme.background,
    cursor: terminal.theme.cursor,
  };
}

/**
 * The page background as painted: `canvas` composited over black for a dark theme or white for a light
 * one, so it is always opaque. `--ink` is this colour, so the page paints exactly what the rail and its
 * text are measured against. An opaque `canvas` is itself.
 */
function pageBacking(light: boolean, colors: ThemeColors): Rgba {
  return opaqueOver(parseColourOrThrow(colors.canvas), light ? WHITE : BLACK);
}

/**
 * Danger text on the rail, measured as painted: the rail is `--chrome` over the opaque `--ink` (the page
 * background under it), and the text is composited over the rail. It is `--danger` when that reaches
 * 4.5:1, else the painted `--danger` mixed toward the painted `--text` in 0.05 steps until one does, else
 * black or white, whichever contrasts more with the painted rail (always at least 4.58:1). The theme's
 * own colours are not changed.
 */
function chromeDanger(colors: ThemeColors, page: Rgba): string {
  const rail = opaqueOver(parseColourOrThrow(colors.chrome), page);
  const danger = opaqueOver(parseColourOrThrow(colors.blocked), rail);
  const text = opaqueOver(parseColourOrThrow(colors.foreground), rail);
  if (contrastRatio(danger, rail) >= TEXT_MINIMUM) return colors.blocked;
  for (let step = 1; step <= CHROME_DANGER_STEPS; step += 1) {
    const candidate = mix(danger, text, step / CHROME_DANGER_STEPS);
    if (contrastRatio(candidate, rail) >= TEXT_MINIMUM) return formatColour(candidate);
  }
  return formatColour(contrastRatio(BLACK, rail) >= contrastRatio(WHITE, rail) ? BLACK : WHITE);
}

/**
 * The diff's colours, all opaque because its fixed columns cover scrolled code. Each tint is the painted
 * `--surface` mixed toward a theme colour. `--diff-muted` is the painted `--text-muted`, mixed toward
 * `--text` in 0.05 steps until it reaches 4.5:1 on the three line tints, and `--text` if none does.
 */
function diffColours(colors: ThemeColors, page: Rgba, light: boolean): Record<string, string> {
  const surface = opaqueOver(parseColourOrThrow(colors.surface), page);
  const painted = (colour: string): Rgba => opaqueOver(parseColourOrThrow(colour), surface);
  const mode = light ? 'light' : 'dark';
  const tint = (colour: string, amount: number): Rgba => mix(surface, painted(colour), amount);
  const added = tint(colors.ansi2, DIFF_TINT[mode]);
  const removed = tint(colors.muted, DIFF_TINT[mode]);
  const changed = tint(colors.accent, DIFF_TINT[mode]);
  const muted = painted(colors.muted);
  const text = painted(colors.foreground);
  let quiet = muted;
  for (let step = 1; step <= DIFF_MUTED_STEPS; step += 1) {
    if ([added, removed, changed].every((ground) => contrastRatio(quiet, ground) >= TEXT_MINIMUM)) break;
    quiet = mix(muted, text, step / DIFF_MUTED_STEPS);
  }
  return {
    '--diff-added': formatColour(added),
    '--diff-removed': formatColour(removed),
    '--diff-changed': formatColour(changed),
    '--diff-mark': formatColour(tint(colors.accent, DIFF_MARK_TINT[mode])),
    '--diff-muted': formatColour(quiet),
  };
}

/** The ground of a value that changed: the painted `--surface` mixed toward purple, opaque so that it looks the same in a chosen row. */
function changedGround(colors: ThemeColors, page: Rgba): string {
  const surface = opaqueOver(parseColourOrThrow(colors.surface), page);
  return formatColour(mix(surface, parseColourOrThrow(CHANGED_PURPLE), CHANGED_TINT));
}

/** The look as root CSS variable values, in LOOK_VARIABLE_NAMES order. */
export function lookVariables(look: Look): Record<string, string> {
  const { colors, light } = look.theme;
  const page = pageBacking(light, colors);
  const opaqueCanvas = parseColourOrThrow(colors.canvas).a === 255;
  const variables: Record<string, string> = {
    '--ink': opaqueCanvas ? colors.canvas : formatColour(page),
    '--surface': colors.surface,
    '--raised': colors.raised,
    '--chrome': colors.chrome,
    '--terminal-background': look.terminal.theme.background,
    '--text': colors.foreground,
    '--text-muted': colors.muted,
    '--control-border': colors.muted,
    '--purple': colors.accent,
    '--lavender': colors.accent,
    '--amber': colors.working,
    '--success': colors.ansi2,
    '--danger': colors.blocked,
    '--chrome-danger': chromeDanger(colors, page),
    '--selection': colors.selection,
    '--scrim': formatColour(withAlpha(page, SCRIM_ALPHA)),
    ...diffColours(colors, page, light),
    '--changed': changedGround(colors, page),
  };
  SERIES_COLOURS.forEach((name, index) => {
    variables[`--series-${index}`] = colors[name];
  });
  variables['--font-ui'] = look.uiFontFamily;
  variables['--font-mono'] = look.terminal.fontFamily;
  return variables;
}

/** The faces the first render waits for: the terminal faces, then the bundled UI faces. */
export function fontLoadSpecs(look: Look): string[] {
  return [
    ...look.terminal.faces,
    `400 14px '${BUNDLED_FONT.ui}'`,
    `600 14px '${BUNDLED_FONT.ui}'`,
    `700 18px '${BUNDLED_FONT.display}'`,
  ];
}

export function sameTerminalLook(a: TerminalLook, b: TerminalLook): boolean {
  const { theme: themeA, faces: facesA, ...restA } = a;
  const { theme: themeB, faces: facesB, ...restB } = b;
  const same = <T extends object>(x: T, y: T): boolean =>
    (Object.keys(x) as (keyof T)[]).every((key) => x[key] === y[key]);
  return (
    same(restA, restB) &&
    same(themeA, themeB) &&
    facesA.length === facesB.length &&
    facesA.every((face, index) => face === facesB[index])
  );
}
