import type { Look } from './look';
import type { ResolvedTheme, ThemeColors } from './theme';
import type { PageTheme } from './webPage';

/** The names a web page knows Combine's main colours by, `pages/sdk.rs` in the app. */
const NAMES: Readonly<Record<string, keyof ThemeColors>> = {
  background: 'background',
  surface: 'surface',
  raised: 'raised',
  text: 'foreground',
  muted: 'muted',
  border: 'border',
  accent: 'accent',
  'accent-text': 'accent_foreground',
  red: 'ansi1',
  green: 'ansi2',
  yellow: 'ansi3',
  blue: 'ansi4',
};

const named = ({ colors }: ResolvedTheme) => Object.fromEntries(Object.entries(NAMES).map(([name, from]) => [name, colors[from]]));

/** What a web page is told of a look. `otherTheme` is for a test copy that an agent asks for in the other appearance. */
export function pageTheme({ theme, otherTheme }: Pick<Look, 'theme' | 'otherTheme'>): PageTheme {
  return { light: theme.light, colors: named(theme), other: named(otherTheme) };
}
