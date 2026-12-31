export const COLOR = {
  ink: '#0b0c10',
  surface: '#14151d',
  raised: '#1d1e2a',
  purple: '#7770dc',
  lavender: '#aba5ff',
  amber: '#ffaa10',
  text: '#f7f7fb',
  textMuted: '#b8bac8',
  controlBorder: '#777a8e',
  success: '#5fd6a0',
  danger: '#ff8a80',
  selection: '#aba5ff4d',
  scrim: '#0b0c1099',
  diffAdded: '#233c37',
  diffRemoved: '#35363f',
  diffChanged: '#32324a',
  diffMark: '#504f77',
  changed: '#46437d',
} as const;

/** What the ground of a value that changed is mixed from: the brand's purple in every theme, whose accent can be the blue of its chosen rows. */
export const CHANGED_PURPLE = COLOR.purple;

export const BUNDLED_FONT = {
  display: 'Manrope',
  ui: 'Inter',
  mono: 'JetBrains Mono',
} as const;

export const FONT_FAMILY = {
  display: "'Manrope', system-ui, sans-serif",
  ui: "'Inter', system-ui, sans-serif",
  mono: "'JetBrains Mono', Menlo, monospace",
} as const;
